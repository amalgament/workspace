use fusionauth::FusionAuthClient;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, method, path},
};

use super::end_fusionauth_session;

const REFRESH_TOKEN: &str = "refresh-token";
const TENANT: &str = "tenant";

fn client(fusionauth: &MockServer) -> FusionAuthClient {
    FusionAuthClient::new(
        "api-key".into(),
        "client-id".into(),
        "client-secret".into(),
        fusionauth.uri(),
        "http://localhost/oauth/redirect".into(),
        "google-client-id".into(),
        "google-client-secret".into(),
    )
}

/// FusionAuth's refresh-token revocation, answering `status`, called exactly `calls` times
/// with the token in a JSON body.
async fn revoke(server: &MockServer, status: u16, calls: u64) {
    Mock::given(method("DELETE"))
        .and(path("/api/jwt/refresh"))
        .and(body_json(serde_json::json!({ "token": REFRESH_TOKEN })))
        .respond_with(ResponseTemplate::new(status))
        .expect(calls)
        .mount(server)
        .await;
}

/// FusionAuth's tenant logout, called exactly `calls` times.
async fn tenant_logout(server: &MockServer, calls: u64) {
    Mock::given(method("POST"))
        .and(path("/oauth2/logout"))
        .respond_with(ResponseTemplate::new(200))
        .expect(calls)
        .mount(server)
        .await;
}

#[tokio::test]
async fn logout_revokes_the_refresh_token_and_logs_out_of_the_tenant() {
    let server = MockServer::start().await;
    revoke(&server, 200, 1).await;
    tenant_logout(&server, 1).await;

    end_fusionauth_session(&client(&server), Some(REFRESH_TOKEN), Some(TENANT)).await;
}

#[tokio::test]
async fn a_refresh_token_fusionauth_no_longer_knows_still_logs_out() {
    let server = MockServer::start().await;
    revoke(&server, 404, 1).await;
    tenant_logout(&server, 1).await;

    end_fusionauth_session(&client(&server), Some(REFRESH_TOKEN), Some(TENANT)).await;
}

#[tokio::test]
async fn a_failed_revocation_does_not_stop_the_tenant_logout() {
    let server = MockServer::start().await;
    revoke(&server, 500, 1).await;
    tenant_logout(&server, 1).await;

    end_fusionauth_session(&client(&server), Some(REFRESH_TOKEN), Some(TENANT)).await;
}

#[tokio::test]
async fn without_a_refresh_token_nothing_is_revoked() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path("/api/jwt/refresh"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    // Two sign-outs below, one tenant logout each.
    tenant_logout(&server, 2).await;

    end_fusionauth_session(&client(&server), None, Some(TENANT)).await;
    end_fusionauth_session(&client(&server), Some(""), Some(TENANT)).await;
}

#[tokio::test]
async fn a_request_without_a_fusionauth_session_still_revokes_its_refresh_token() {
    let server = MockServer::start().await;
    revoke(&server, 200, 1).await;
    tenant_logout(&server, 0).await;

    end_fusionauth_session(&client(&server), Some(REFRESH_TOKEN), None).await;
}
