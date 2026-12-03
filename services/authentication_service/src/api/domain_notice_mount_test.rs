use super::{mount_at_root_and_prefix, where_people_sign_up};
use crate::service::signup_policy::SignupPolicy;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use tower::ServiceExt;

/// Stands in for the team domain notice route: reaching it would send email.
fn domain_notice_stand_in() -> axum::Router {
    axum::Router::new().route(
        "/team/domain-notice",
        axum::routing::post(|| async { StatusCode::OK }),
    )
}

async fn post_domain_notice(policy: &SignupPolicy, uri: &str) -> StatusCode {
    mount_at_root_and_prefix(where_people_sign_up(policy, domain_notice_stand_in))
        .oneshot(
            Request::builder()
                .uri(uri)
                .method("POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

/// Where accounts come only from the identity bridge, the domain notice
/// route does not exist at either mount, so nothing can ask the mailer to
/// send it.
#[tokio::test]
async fn domain_notice_is_not_mounted_where_signup_is_bridge_only() {
    for uri in ["/team/domain-notice", "/auth/team/domain-notice"] {
        assert_eq!(
            post_domain_notice(&SignupPolicy::bridge_only(), uri).await,
            StatusCode::NOT_FOUND,
            "{uri}"
        );
    }
}

/// Upstream's behaviour: where people sign up on their own, it is mounted.
#[tokio::test]
async fn domain_notice_is_mounted_where_people_sign_up() {
    for uri in ["/team/domain-notice", "/auth/team/domain-notice"] {
        assert_eq!(
            post_domain_notice(&SignupPolicy::allow_all(), uri).await,
            StatusCode::OK,
            "{uri}"
        );
    }
}
