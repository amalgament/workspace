use axum::http::HeaderValue;

use super::*;
use crate::domain::policy::Refusal;

const SECRET: &str = "bridge-secret";

fn headers(timestamp: &str, signature: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        TIMESTAMP_HEADER,
        HeaderValue::from_str(timestamp).expect("header"),
    );
    headers.insert(
        SIGNATURE_HEADER,
        HeaderValue::from_str(signature).expect("header"),
    );
    headers
}

fn sign(timestamp: &str, body: &[u8]) -> String {
    webhook_signature::sign(SECRET, timestamp, body).expect("signature")
}

#[test]
fn a_fresh_signature_of_the_body_passes() {
    let body = br#"{"action":"page","slug":"abcdefghijkl","ip":"1.2.3.4"}"#;
    assert!(signed(
        SECRET,
        &headers("1000", &sign("1000", body)),
        body,
        1000 + MAX_SKEW_SECONDS
    ));
}

#[test]
fn a_stale_changed_or_missing_signature_fails() {
    let body = br#"{"action":"page"}"#;
    let good = sign("1000", body);
    assert!(!signed(
        SECRET,
        &headers("1000", &good),
        body,
        1000 + MAX_SKEW_SECONDS + 1
    ));
    assert!(!signed(
        SECRET,
        &headers("1000", &good),
        body,
        1000 - MAX_SKEW_SECONDS - 1
    ));
    assert!(!signed(
        SECRET,
        &headers("1000", &good),
        br#"{"action":"query"}"#,
        1000
    ));
    assert!(!signed(SECRET, &headers("1001", &good), body, 1000));
    assert!(!signed(SECRET, &headers("soon", &good), body, 1000));
    assert!(!signed("", &headers("1000", &good), body, 1000));
    assert!(!signed(SECRET, &HeaderMap::new(), body, 1000));
}

#[test]
fn the_body_names_its_action_and_fields() {
    let body: BridgeBody = serde_json::from_str(
        r#"{"action":"add_row","slug":"abcdefghijkl","host":"tools.example.com","ip":"1.2.3.4","visitor":null,
            "databaseId":"00000000-0000-0000-0000-0000000000d3",
            "tableId":"00000000-0000-0000-0000-0000000000d4",
            "cells":[{"column":"00000000-0000-0000-0000-0000000000c1","value":{"type":"text","value":"Ada"}}],
            "turnstile":true}"#,
    )
    .expect("body");
    assert_eq!(body.action, Action::AddRow);
    assert_eq!(body.host, "tools.example.com");
    assert_eq!(body.cells.len(), 1);
    assert!(body.turnstile);
}

#[test]
fn failures_answer_with_the_contract_codes() {
    for (error, status) in [
        (PublishingError::NotPublished, StatusCode::NOT_FOUND),
        (PublishingError::Disabled, StatusCode::NOT_FOUND),
        (PublishingError::SignIn, StatusCode::UNAUTHORIZED),
        (
            PublishingError::Refused(Refusal::Column),
            StatusCode::FORBIDDEN,
        ),
        (
            PublishingError::Invalid("no".to_owned()),
            StatusCode::BAD_REQUEST,
        ),
        (PublishingError::SlowDown, StatusCode::TOO_MANY_REQUESTS),
        (PublishingError::NotAvailable, StatusCode::FORBIDDEN),
        (
            PublishingError::Internal(
                rootcause::Report::new(std::io::Error::other("x")).into_dynamic(),
            ),
            StatusCode::BAD_GATEWAY,
        ),
    ] {
        assert_eq!(bridge_failure(error).status(), status);
    }
}

#[test]
fn a_visitor_row_reads_select_options_by_id_label_or_several() {
    // The runtime's add_row body: one select cell by id, a multi-select by
    // id and label, as a published form sends them.
    let body = r#"{"action":"add_row","slug":"abcdefghijkl","host":"apps.example.com","ip":"1.2.3.4",
        "databaseId":"01a2005c-0000-7000-8000-000000000001","tableId":"01a2005c-0000-7000-8000-000000000002",
        "turnstile":true,
        "cells":[
          {"column":"01a2005c-c9bb-780e-badf-dc402b137c57","value":{"type":"options","value":[{"id":"01a2005c-c9bb-780e-badf-dc402b137c58"}]}},
          {"column":"01a2005c-c9bb-780e-badf-dc402b137c59","value":{"type":"options","value":[{"id":"01a2005c-c9bb-780e-badf-dc402b137c58"},{"label":"Rush"}]}}
        ]}"#;
    let parsed: BridgeBody = serde_json::from_str(body).expect("parsed");
    assert_eq!(parsed.cells.len(), 2);
    assert!(matches!(
        &parsed.cells[0].value,
        models_databases::CellValue::Options(options) if options.len() == 1
    ));
    assert!(matches!(
        &parsed.cells[1].value,
        models_databases::CellValue::Options(options)
            if matches!(&options[1], models_databases::OptionRef::Label(label) if label == "Rush")
    ));
}

#[test]
fn a_visitor_action_carries_its_name_and_plain_input() {
    let body = r#"{"action":"run_action","slug":"abcdefghijkl","host":"apps.example.com","ip":"1.2.3.4",
        "name":"sendMessage","input":{"name":"Ada","email":"ada@example.com"},"turnstile":true}"#;
    let parsed: BridgeBody = serde_json::from_str(body).expect("parsed");
    assert_eq!(parsed.action, Action::RunAction);
    assert_eq!(parsed.name.as_deref(), Some("sendMessage"));
    assert_eq!(parsed.input.len(), 2);
    assert!(parsed.turnstile);
}

#[tokio::test]
async fn an_action_visitors_cannot_run_answers_not_available() {
    let response = bridge_failure(PublishingError::NotAvailable);
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let bytes = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .expect("body");
    let body: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(body["error"], "not_available");
}
