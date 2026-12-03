//! Proof against a real FusionAuth that a refresh token issued by the
//! server-side passwordless pair (the Amalgament identity bridge's sign-in)
//! can be refreshed and revoked the way the MCP OAuth broker does it.
//!
//! Ignored by default: it needs a running FusionAuth. Run it with
//! `infra/amalgament/fusionauth-refresh-proof.sh`, which starts a throwaway
//! FusionAuth and Postgres with an application configured as production's
//! (`infra/amalgament/env/kickstart.py`), runs this test, and removes them.
//!
//! Environment: FUSIONAUTH_TEST_URL, FUSIONAUTH_TEST_API_KEY,
//! FUSIONAUTH_TEST_APP_ID, FUSIONAUTH_TEST_CLIENT_SECRET, FUSIONAUTH_TEST_EMAIL.

use base64::Engine;
use fusionauth::FusionAuthClient;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

fn client() -> FusionAuthClient {
    FusionAuthClient::new(
        env("FUSIONAUTH_TEST_API_KEY"),
        env("FUSIONAUTH_TEST_APP_ID"),
        env("FUSIONAUTH_TEST_CLIENT_SECRET"),
        env("FUSIONAUTH_TEST_URL"),
        "http://localhost/mcp/oauth/callback".to_owned(),
        String::new(),
        String::new(),
    )
}

fn sub_of(jwt: &str) -> String {
    let payload = jwt.split('.').nth(1).expect("a JWT");
    let claims: serde_json::Value = serde_json::from_slice(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload)
            .expect("base64url payload"),
    )
    .expect("JSON claims");
    claims["sub"].as_str().expect("sub").to_owned()
}

/// The bridge's sign-in: start returns a code without sending anything,
/// complete returns an ordinary session.
async fn passwordless(fa: &FusionAuthClient) -> (String, String) {
    let email = env("FUSIONAUTH_TEST_EMAIL");
    let code = fa
        .start_passwordless_login(&email, "http://localhost/app")
        .await
        .expect("passwordless start");
    let done = fa
        .complete_passwordless_login(&code)
        .await
        .expect("passwordless complete");
    assert_eq!(done.user.email.to_lowercase(), email.to_lowercase());
    assert!(
        !done.refresh_token.is_empty(),
        "the application must issue refresh tokens"
    );
    (done.token, done.refresh_token)
}

#[tokio::test]
#[ignore = "needs a running FusionAuth; see infra/amalgament/fusionauth-refresh-proof.sh"]
async fn oauth_refresh_grant_accepts_a_passwordless_refresh_token_and_revocation_ends_it() {
    let fa = client();
    let (access, refresh) = passwordless(&fa).await;
    let sub = sub_of(&access);

    // What the broker's refresh does: the OAuth2 refresh_token grant.
    let first = fa.complete_refresh_token_grant(&refresh).await;
    println!(
        "oauth2 refresh grant of a passwordless refresh token: {}",
        if first.is_ok() { "ACCEPTED" } else { "REFUSED" }
    );
    let first =
        first.expect("the /oauth2/token refresh grant must accept a passwordless refresh token");
    assert_eq!(sub_of(&first.access_token), sub, "same user after refresh");
    let second = fa
        .complete_refresh_token_grant(&first.refresh_token)
        .await
        .expect("a refreshed token refreshes again");
    assert_eq!(sub_of(&second.access_token), sub);

    // What the broker's /revoke does.
    let current = second.refresh_token.clone();
    fa.revoke_refresh_token(&current).await.expect("revoke");
    let after = fa.complete_refresh_token_grant(&current).await;
    println!(
        "oauth2 refresh grant after revocation: {}",
        if after.is_ok() { "ACCEPTED" } else { "REFUSED" }
    );
    assert!(after.is_err(), "a revoked refresh token must not refresh");
    // Revoking again is not an error, so a retried /revoke succeeds.
    fa.revoke_refresh_token(&current)
        .await
        .expect("revoking twice");
}

#[tokio::test]
#[ignore = "needs a running FusionAuth; see infra/amalgament/fusionauth-refresh-proof.sh"]
async fn jwt_refresh_api_accepts_a_passwordless_refresh_token_and_revocation_ends_it() {
    let fa = client();
    let (access, refresh) = passwordless(&fa).await;
    let sub = sub_of(&access);

    // The Login API's own refresh, which the console uses (/jwt/refresh).
    let (token, rotated) = fa
        .refresh_token(&access, &refresh)
        .await
        .expect("/api/jwt/refresh");
    println!("/api/jwt/refresh of a passwordless refresh token: ACCEPTED");
    assert_eq!(sub_of(&token), sub);

    fa.revoke_refresh_token(&rotated).await.expect("revoke");
    let after = fa.refresh_token(&token, &rotated).await;
    println!(
        "/api/jwt/refresh after revocation: {}",
        if after.is_ok() { "ACCEPTED" } else { "REFUSED" }
    );
    assert!(after.is_err(), "a revoked refresh token must not refresh");
}
