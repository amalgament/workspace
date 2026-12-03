use axum::http::StatusCode;
use axum::response::IntoResponse;

use super::*;

#[tokio::test]
async fn saving_under_prepaid_credit_is_refused_with_a_clear_403() {
    let response = AgentApiKeyError::from(AgentKeyError::CreditsOnly).into_response();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .expect("body");
    let value: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        value,
        serde_json::json!({
            "message": "Agents use workspace credits; own API keys are not available."
        })
    );
}
