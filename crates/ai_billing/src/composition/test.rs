use super::*;
use crate::{AiAdmissionError, AiFeature};
use macro_user_id::user_id::MacroUserIdStr;

#[sqlx::test(migrator = "macro_db_migrator::MACRO_DB_MIGRATIONS")]
async fn configured_recorders_preserve_analytics_and_count_only_enabled_billable_usage(
    pool: PgPool,
) {
    use crate::domain::{BillingPeriod, UsageReader, cost_cents};
    use ai_usage::{UsageApiParams, UsageContext, UsageRepo};
    use std::time::Duration;

    let user = MacroUserIdStr::try_from("macro|quota@example.com".to_owned()).unwrap();
    let disabled =
        ai_usage::pg_recorder_with_enforcement(pool.clone(), AiUsageEnforcement::Disabled);
    let enabled = ai_usage::pg_recorder_with_enforcement(pool.clone(), AiUsageEnforcement::Enabled);
    for (recorder, context) in [
        (
            ai_usage::pg_recorder(pool.clone()),
            UsageContext::new(AiFeature::Chat, user.clone()),
        ),
        (disabled, UsageContext::new(AiFeature::Chat, user.clone())),
        (
            enabled.clone(),
            UsageContext::new(AiFeature::Chat, user.clone()),
        ),
        (
            enabled.clone(),
            UsageContext::new(AiFeature::Memory, user.clone()),
        ),
        (enabled, UsageContext::system(AiFeature::Chat)),
    ] {
        assert!(recorder.tracking().is_some());
        recorder.record(context.into_event(
            "claude-opus-5".into(),
            ai_usage::UsageAmount::Tokens {
                input: 1_000_000,
                output: 0,
                cache_read: 0,
                cache_write: 0,
            },
        ));
    }

    let analytics = ai_usage::outbound::PgUsageRepo::new(pool.clone());
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if analytics
                .query_usage(&UsageApiParams::default())
                .await
                .unwrap()
                .len()
                == 5
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("all analytics writes must finish, including uncounted usage");

    let usage = PgUsageReader::new(pool)
        .usage_cost_cents_by_user(
            &[user.clone(), ai_usage::SYSTEM_USER_ID.clone()],
            BillingPeriod::current(None, chrono::Utc::now()),
        )
        .await
        .unwrap();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].user, user);
    assert_eq!(usage[0].used_cents, cost_cents(5.0));
}

#[tokio::test]
async fn configured_composition_skips_billing_only_for_disabled_or_exempt_work() {
    // A closed pool makes every billing access fail immediately, without relying
    // on a database, network port, or the process environment.
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://localhost/unused")
        .unwrap();
    pool.close().await;
    let user = MacroUserIdStr::try_from("macro|quota@example.com".to_owned()).unwrap();
    let disabled = pg_admission_service(
        pool.clone(),
        AiUsageEnforcement::Disabled,
        AiPricing::testing(),
        None,
    );
    assert_eq!(disabled.admit(&user, AiFeature::Chat).await, Ok(()));

    let enabled = pg_admission_service(
        pool.clone(),
        AiUsageEnforcement::Enabled,
        AiPricing::testing(),
        None,
    );
    for feature in ai_usage::NON_BILLABLE_AI_FEATURES {
        assert_eq!(enabled.admit(&user, feature).await, Ok(()));
    }
    assert_eq!(
        enabled
            .admit(&ai_usage::SYSTEM_USER_ID, AiFeature::Chat)
            .await,
        Ok(())
    );
    assert_eq!(
        enabled.admit(&user, AiFeature::Chat).await,
        Err(AiAdmissionError::Unavailable)
    );
}

#[tokio::test]
async fn every_feature_refuses_all_ai_when_a_host_has_no_platform_client() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://localhost/unused")
        .unwrap();
    pool.close().await;
    let user = MacroUserIdStr::try_from("macro|quota@example.com".to_owned()).unwrap();
    let admission = pg_admission_service(
        pool,
        AiUsageEnforcement::EveryFeature,
        AiPricing::testing(),
        None,
    );
    for feature in [AiFeature::Chat, AiFeature::Memory] {
        assert_eq!(
            admission.admit(&user, feature).await,
            Err(AiAdmissionError::Denied(
                crate::DenyReason::PlatformNotLinked
            ))
        );
    }
}

#[tokio::test]
async fn platform_credits_decide_for_a_linked_user_when_a_client_is_given() {
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };
    // Workspace billing cannot answer (closed pool), so an admitted call
    // proves the platform's answer was used instead.
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://localhost/unused")
        .unwrap();
    pool.close().await;
    let auth = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/check"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "linked": true, "allowed": true })),
        )
        .expect(1)
        .mount(&auth)
        .await;
    let user = MacroUserIdStr::try_from("macro|linked@example.com".to_owned()).unwrap();
    let admission = pg_admission_service(
        pool,
        AiUsageEnforcement::Enabled,
        AiPricing::testing(),
        Some(Arc::new(AuthServiceClient::new(
            "internal-key".to_owned(),
            auth.uri(),
        ))),
    );
    assert_eq!(admission.admit(&user, AiFeature::Chat).await, Ok(()));
    // Background work never asks: `expect(1)` above.
    assert_eq!(admission.admit(&user, AiFeature::Memory).await, Ok(()));
    auth.verify().await;
}

#[tokio::test]
async fn every_feature_refuses_background_work_without_credit_and_asks_once() {
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };
    // Counting the skip needs the database; with it closed the count is
    // logged and dropped, and the refusal still stands.
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://localhost/unused")
        .unwrap();
    pool.close().await;
    let auth = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/check"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({ "linked": true, "allowed": false, "reason": "no_credit" }),
        ))
        .expect(1)
        .mount(&auth)
        .await;
    let user = MacroUserIdStr::try_from("macro|linked@example.com".to_owned()).unwrap();
    let admission = pg_admission_service(
        pool,
        AiUsageEnforcement::EveryFeature,
        AiPricing::testing(),
        Some(Arc::new(AuthServiceClient::new(
            "internal-key".to_owned(),
            auth.uri(),
        ))),
    );
    let background = ai_usage::NON_BILLABLE_AI_FEATURES
        .into_iter()
        .filter(|feature| crate::domain::is_background(*feature));
    for feature in background {
        assert_eq!(
            admission.admit(&user, feature).await,
            Err(AiAdmissionError::Denied(
                crate::DenyReason::AllowanceExhausted
            )),
            "{feature:?}"
        );
    }
    // One platform check for the whole burst: `expect(1)` above.
    auth.verify().await;
}
