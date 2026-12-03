use super::*;

/// With `SANDBOX_MODEL_PROXY_ENABLED` off the egress service gets no metered
/// models, so the model route is not mounted, whatever else is configured.
#[tokio::test]
async fn sandbox_model_proxy_off_gives_the_egress_no_models() {
    let pool =
        sqlx::PgPool::connect_lazy("postgres://unused@localhost:1/unused").expect("lazy pool");
    for prepaid_every_feature in [false, true] {
        let models = from_config(false, prepaid_every_feature, None, &pool).expect("off is valid");
        assert!(
            models.is_none(),
            "prepaid_every_feature={prepaid_every_feature}"
        );
    }
}

async fn answered(error: MeteredProxyError) -> (StatusCode, serde_json::Value) {
    let response = refusal(error).expect("answered, not an egress error");
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("a body")
        .to_bytes();
    (status, serde_json::from_slice(&body).expect("JSON"))
}

/// A provider's 429 and 500 reach the agent as our envelope with a plain
/// message, keeping the status it retries on, and never the provider's body.
#[tokio::test]
async fn provider_errors_become_the_envelope() {
    let (status, body) = answered(MeteredProxyError::Upstream {
        status: 429,
        body: r#"{"error":{"message":"gateway key abc over its limit"}}"#.to_owned(),
    })
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["error"]["code"], "rate_limited");
    assert!(!body.to_string().contains("abc"));

    let (status, body) = answered(MeteredProxyError::Upstream {
        status: 500,
        body: "upstream exploded".to_owned(),
    })
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["error"]["code"], "provider_down");
    assert_eq!(
        body["error"]["message"],
        "AI is temporarily unavailable. Please try again in a few minutes."
    );
}
