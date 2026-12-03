//! The full DCR-to-token flow with sign-in through a fake Amalgament platform.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use super::*;
use crate::{
    domain::{
        browser_binding::BrowserBinding,
        models::{
            AccessToken, AuthorizationStart, CallbackRequest, ClientRegistrationRequest,
            RevocationRequest, TokenRequest, UpstreamTokens, UserConsent,
        },
        ports::{
            ClientRegistrationStore, EmailCodeProvider, RefreshTokenBindingStore,
            UpstreamGrantError,
        },
        redirect_uri::RedirectUriPolicy,
        resource::McpResources,
        service::{
            CompleteCallbackError, McpAuthProxyService, McpAuthProxyServiceDeps,
            McpAuthProxyServiceImpl, TokenExchangeError,
        },
    },
    test_support::{
        CHATGPT_RESOURCE, FakeClientRegistry, FakeEmailCodes, FakeInflightAuth,
        FakeMacroApiTokens, FakeOAuthProvider, HARNESS_RESOURCE, LOOPBACK_REDIRECT_URI,
        REFRESHED_ACCESS_TOKEN, VICTIM_CODE_VERIFIER, code_challenge_for, query_param,
    },
};

const START: &str = "https://console.example/auth/amalgament/mcp/start";
const BRIDGED_ACCESS: &str = "bridged-user-access-token";
const BRIDGED_REFRESH: &str = "bridged-user-refresh-token";

/// Stands in for the platform plus the authentication service: after the
/// person signs in, a one-time code is minted for one broker session; redeeming
/// it yields the bridged user's FusionAuth tokens, once.
#[derive(Default)]
struct FakePlatform {
    codes: Mutex<HashMap<String, String>>,
    redeemed: Mutex<Vec<(String, String)>>,
}

impl FakePlatform {
    fn sign_in(&self, session: &str) -> String {
        let code = format!("hop-{}", self.codes.lock().unwrap().len() + 1);
        self.codes
            .lock()
            .unwrap()
            .insert(code.clone(), session.to_owned());
        code
    }
}

impl PlatformCodeRedeemer for FakePlatform {
    fn redeem<'a>(&'a self, code: &'a str, session: &'a str) -> UpstreamTokensFuture<'a> {
        Box::pin(async move {
            self.redeemed
                .lock()
                .unwrap()
                .push((code.to_owned(), session.to_owned()));
            let bound = self.codes.lock().unwrap().remove(code);
            if bound.as_deref() != Some(session) {
                return Err(UpstreamGrantError::InvalidGrant {
                    detail: "code unknown, spent, or minted for another session".to_owned(),
                });
            }
            Ok(UpstreamTokens {
                access_token: AccessToken::from(BRIDGED_ACCESS),
                refresh_token: RefreshToken::from(BRIDGED_REFRESH),
                expires_in: 3600,
            })
        })
    }
}

/// The platform's membership answer at refresh: current, removed, or no answer.
#[derive(Default)]
struct FakeMembership {
    answer: Mutex<Option<bool>>,
    asked_with: Mutex<Vec<String>>,
}

impl crate::domain::ports::GrantHolderCheck for FakeMembership {
    fn still_current<'a>(
        &'a self,
        access_token: &'a AccessToken,
        client_id: &'a str,
    ) -> crate::domain::ports::HolderCheckFuture<'a> {
        Box::pin(async move {
            assert!(!client_id.is_empty(), "the check names the client");
            self.asked_with
                .lock()
                .unwrap()
                .push(access_token.as_str().to_owned());
            match *self.answer.lock().unwrap() {
                Some(answer) => Ok(answer),
                None => anyhow::bail!("platform unavailable"),
            }
        })
    }
}

struct Setup {
    service: McpAuthProxyServiceImpl<FakeInflightAuth>,
    inflight: Arc<FakeInflightAuth>,
    platform: Arc<FakePlatform>,
    fusionauth: Arc<FakeOAuthProvider>,
    membership: Arc<FakeMembership>,
    browser: BrowserBinding,
}

fn setup() -> Setup {
    let inflight = Arc::new(FakeInflightAuth::default());
    let registry = Arc::new(FakeClientRegistry::default());
    let platform = Arc::new(FakePlatform::default());
    let fusionauth = Arc::new(FakeOAuthProvider::new());
    let membership = Arc::new(FakeMembership::default());
    *membership.answer.lock().unwrap() = Some(true);
    let provider = PlatformSignInProvider::new(
        START,
        Arc::clone(&platform) as Arc<dyn PlatformCodeRedeemer>,
        Arc::clone(&fusionauth) as Arc<dyn OAuthProvider>,
    )
    .expect("a valid start URL");
    let service = McpAuthProxyServiceImpl::new(McpAuthProxyServiceDeps {
        public_url: "https://console.example/mcp".to_owned(),
        redirect_uri_policy: RedirectUriPolicy::new(["claude.ai", "chatgpt.com"]),
        inflight_auth: Arc::clone(&inflight),
        client_registrations: Arc::clone(&registry) as Arc<dyn ClientRegistrationStore>,
        refresh_token_bindings: Arc::clone(&registry) as Arc<dyn RefreshTokenBindingStore>,
        oauth_provider: Arc::new(provider),
        grant_holder_check: Some(
            Arc::clone(&membership) as Arc<dyn crate::domain::ports::GrantHolderCheck>
        ),
        email_codes: Arc::new(FakeEmailCodes::default()) as Arc<dyn EmailCodeProvider>,
        resources: McpResources::new(HARNESS_RESOURCE.to_owned(), CHATGPT_RESOURCE.to_owned()),
        macro_api_tokens: Arc::new(FakeMacroApiTokens),
    });
    Setup {
        service,
        inflight,
        platform,
        fusionauth,
        membership,
        browser: BrowserBinding::generate(),
    }
}

async fn register_and_authorize(s: &Setup) -> (String, String) {
    let client_id = s
        .service
        .register_client(ClientRegistrationRequest {
            client_name: Some("claude".to_owned()),
            redirect_uris: vec![LOOPBACK_REDIRECT_URI.to_owned()],
        })
        .await
        .expect("registration")
        .client_id;
    let start = s
        .service
        .start_authorization(
            crate::domain::models::AuthorizeRequest {
                response_type: "code".to_owned(),
                client_id: client_id.clone(),
                redirect_uri: LOOPBACK_REDIRECT_URI.to_owned(),
                state: "client-state".to_owned(),
                code_challenge: code_challenge_for(VICTIM_CODE_VERIFIER),
                code_challenge_method: "S256".to_owned(),
                sign_in: None,
                delivery: None,
                scope: None,
                resource: None,
            },
            s.browser.clone(),
            UserConsent::NotAsked,
        )
        .await
        .expect("authorize");
    // The platform is the only way in: no chooser, no emailed code, no consent
    // prompt for a loopback client.
    let AuthorizationStart::SignIn(authorize_url) = start else {
        panic!("authorize must send the browser to the platform sign-in");
    };
    (client_id, authorize_url)
}

#[tokio::test]
async fn dcr_to_token_through_platform_sign_in() {
    let s = setup();
    let (client_id, authorize_url) = register_and_authorize(&s).await;

    // The browser goes to the platform sign-in, carrying only the broker session.
    let session = s.inflight.only_pending_session_id();
    assert_eq!(authorize_url, format!("{START}?session={session}"));

    // The person signs in on the platform; the browser comes back with a code.
    let hop = s.platform.sign_in(&session);
    let redirect = s
        .service
        .complete_callback(
            CallbackRequest {
                code: Some(hop.clone()),
                state: Some(session.clone()),
                error: None,
                error_description: None,
            },
            Some(s.browser.clone()),
        )
        .await
        .expect("callback");
    assert_eq!(
        s.platform.redeemed.lock().unwrap().clone(),
        vec![(hop, session)]
    );
    assert!(redirect.url.starts_with(LOOPBACK_REDIRECT_URI));
    assert_eq!(
        query_param(&redirect.url, "state").as_deref(),
        Some("client-state")
    );
    let code = query_param(&redirect.url, "code").expect("broker code");

    // PKCE and the redirect URI are checked exactly as before.
    let wrong = s
        .service
        .exchange_token(TokenRequest {
            grant_type: "authorization_code".to_owned(),
            code: Some(code.clone()),
            code_verifier: Some("not-the-verifier-not-the-verifier-0000000000".to_owned()),
            refresh_token: None,
            redirect_uri: Some(LOOPBACK_REDIRECT_URI.to_owned()),
            client_id: Some(client_id.clone()),
            resource: None,
        })
        .await;
    assert!(matches!(
        wrong,
        Err(TokenExchangeError::PkceVerificationFailed)
    ));

    let (client_id, authorize_url) = register_and_authorize(&s).await;
    let session = query_param(&authorize_url, "session").expect("session");
    let hop = s.platform.sign_in(&session);
    let redirect = s
        .service
        .complete_callback(
            CallbackRequest {
                code: Some(hop),
                state: Some(session),
                error: None,
                error_description: None,
            },
            Some(s.browser.clone()),
        )
        .await
        .expect("callback");
    let code = query_param(&redirect.url, "code").expect("broker code");
    let tokens = s
        .service
        .exchange_token(TokenRequest {
            grant_type: "authorization_code".to_owned(),
            code: Some(code),
            code_verifier: Some(VICTIM_CODE_VERIFIER.to_owned()),
            refresh_token: None,
            redirect_uri: Some(LOOPBACK_REDIRECT_URI.to_owned()),
            client_id: Some(client_id.clone()),
            resource: None,
        })
        .await
        .expect("token");
    // The MCP tokens are the bridged user's: the same user the console signs in.
    assert_eq!(tokens.access_token.as_str(), BRIDGED_ACCESS);
    assert_eq!(tokens.refresh_token.as_str(), BRIDGED_REFRESH);

    // Refresh is bound to the client and goes to FusionAuth.
    let refreshed = s
        .service
        .exchange_token(TokenRequest {
            grant_type: "refresh_token".to_owned(),
            code: None,
            code_verifier: None,
            refresh_token: Some(tokens.refresh_token.clone()),
            redirect_uri: None,
            client_id: Some(client_id.clone()),
            resource: None,
        })
        .await
        .expect("refresh");
    assert_eq!(refreshed.access_token.as_str(), REFRESHED_ACCESS_TOKEN);

    // Revocation reaches FusionAuth.
    s.service
        .revoke_token(RevocationRequest {
            token: Some(refreshed.refresh_token.clone()),
            client_id: Some(client_id),
        })
        .await
        .expect("revoke");
    assert!(s.fusionauth.revoked(refreshed.refresh_token.as_str()));
}

#[tokio::test]
async fn a_code_minted_for_another_session_or_used_twice_issues_nothing() {
    let s = setup();
    let (_, first) = register_and_authorize(&s).await;
    let first_session = query_param(&first, "session").expect("session");
    let (_, second) = register_and_authorize(&s).await;
    let second_session = query_param(&second, "session").expect("session");

    // A code from the first person's sign-in, delivered to the second session.
    let hop = s.platform.sign_in(&first_session);
    let swapped = s
        .service
        .complete_callback(
            CallbackRequest {
                code: Some(hop.clone()),
                state: Some(second_session),
                error: None,
                error_description: None,
            },
            Some(s.browser.clone()),
        )
        .await;
    assert!(matches!(
        swapped,
        Err(CompleteCallbackError::AuthorizationCodeExchangeFailed(_))
    ));

    // Spent: the platform does not honor it again, even for its own session.
    let replay = s
        .service
        .complete_callback(
            CallbackRequest {
                code: Some(hop),
                state: Some(first_session),
                error: None,
                error_description: None,
            },
            Some(s.browser.clone()),
        )
        .await;
    assert!(matches!(
        replay,
        Err(CompleteCallbackError::AuthorizationCodeExchangeFailed(_))
    ));
}

#[test]
fn the_start_url_must_be_https_and_bare() {
    let platform = Arc::new(FakePlatform::default()) as Arc<dyn PlatformCodeRedeemer>;
    let fa = Arc::new(FakeOAuthProvider::new()) as Arc<dyn OAuthProvider>;
    for bad in [
        "http://console.example/auth/amalgament/mcp/start",
        "https://console.example/auth/amalgament/mcp/start?next=evil",
        "not a url",
    ] {
        assert!(
            PlatformSignInProvider::new(bad, Arc::clone(&platform), Arc::clone(&fa)).is_err(),
            "{bad}"
        );
    }
    assert!(
        PlatformSignInProvider::new("http://localhost:8085/amalgament/mcp/start", platform, fa)
            .is_ok()
    );
}

async fn tokens_for_new_connection(s: &Setup) -> (String, crate::domain::models::TokenResponse) {
    let (client_id, authorize_url) = register_and_authorize(s).await;
    let session = query_param(&authorize_url, "session").expect("session");
    let hop = s.platform.sign_in(&session);
    let redirect = s
        .service
        .complete_callback(
            CallbackRequest {
                code: Some(hop),
                state: Some(session),
                error: None,
                error_description: None,
            },
            Some(s.browser.clone()),
        )
        .await
        .expect("callback");
    let tokens = s
        .service
        .exchange_token(TokenRequest {
            grant_type: "authorization_code".to_owned(),
            code: query_param(&redirect.url, "code"),
            code_verifier: Some(VICTIM_CODE_VERIFIER.to_owned()),
            refresh_token: None,
            redirect_uri: Some(LOOPBACK_REDIRECT_URI.to_owned()),
            client_id: Some(client_id.clone()),
            resource: None,
        })
        .await
        .expect("token");
    (client_id, tokens)
}

fn refresh_request(client_id: &str, refresh_token: &RefreshToken) -> TokenRequest {
    TokenRequest {
        grant_type: "refresh_token".to_owned(),
        code: None,
        code_verifier: None,
        refresh_token: Some(refresh_token.clone()),
        redirect_uri: None,
        client_id: Some(client_id.to_owned()),
        resource: None,
    }
}

#[tokio::test]
async fn a_removed_member_loses_mcp_access_at_the_next_refresh() {
    let s = setup();
    let (client_id, tokens) = tokens_for_new_connection(&s).await;

    // Still a member: the refresh goes through, asked with the new access token.
    s.service
        .exchange_token(refresh_request(&client_id, &tokens.refresh_token))
        .await
        .expect("a member refreshes");
    assert_eq!(
        s.membership.asked_with.lock().unwrap().clone(),
        vec![REFRESHED_ACCESS_TOKEN.to_owned()]
    );

    // Removed from the organization: refused, and the grant ends everywhere.
    *s.membership.answer.lock().unwrap() = Some(false);
    let refused = s
        .service
        .exchange_token(refresh_request(&client_id, &tokens.refresh_token))
        .await;
    assert!(matches!(
        refused,
        Err(TokenExchangeError::HolderNoLongerEntitled)
    ));
    assert!(
        s.fusionauth.revoked(tokens.refresh_token.as_str()),
        "revoked upstream"
    );

    // Even if they are added back, this grant stays ended: a new sign-in is needed.
    *s.membership.answer.lock().unwrap() = Some(true);
    let again = s
        .service
        .exchange_token(refresh_request(&client_id, &tokens.refresh_token))
        .await;
    assert!(again.is_err(), "an ended grant never refreshes again");
}

#[tokio::test]
async fn no_answer_from_the_platform_refuses_the_refresh_but_keeps_the_grant() {
    let s = setup();
    let (client_id, tokens) = tokens_for_new_connection(&s).await;

    *s.membership.answer.lock().unwrap() = None;
    let unavailable = s
        .service
        .exchange_token(refresh_request(&client_id, &tokens.refresh_token))
        .await;
    assert!(matches!(
        unavailable,
        Err(TokenExchangeError::HolderCheckUnavailable(_))
    ));
    assert!(!s.fusionauth.revoked(tokens.refresh_token.as_str()));

    // Once the platform answers, the same refresh token works.
    *s.membership.answer.lock().unwrap() = Some(true);
    s.service
        .exchange_token(refresh_request(&client_id, &tokens.refresh_token))
        .await
        .expect("the retry succeeds");
}

#[tokio::test]
async fn no_answer_after_a_rotating_refresh_revokes_the_undelivered_token() {
    let inflight = Arc::new(FakeInflightAuth::default());
    let registry = Arc::new(FakeClientRegistry::default());
    let platform = Arc::new(FakePlatform::default());
    let fusionauth = Arc::new(FakeOAuthProvider::rotating("rotated-refresh-token"));
    let membership = Arc::new(FakeMembership::default());
    *membership.answer.lock().unwrap() = Some(true);
    let provider = PlatformSignInProvider::new(
        START,
        Arc::clone(&platform) as Arc<dyn PlatformCodeRedeemer>,
        Arc::clone(&fusionauth) as Arc<dyn OAuthProvider>,
    )
    .expect("a valid start URL");
    let s = Setup {
        service: McpAuthProxyServiceImpl::new(McpAuthProxyServiceDeps {
            public_url: "https://console.example/mcp".to_owned(),
            redirect_uri_policy: RedirectUriPolicy::new(["claude.ai"]),
            inflight_auth: Arc::clone(&inflight),
            client_registrations: Arc::clone(&registry) as Arc<dyn ClientRegistrationStore>,
            refresh_token_bindings: Arc::clone(&registry) as Arc<dyn RefreshTokenBindingStore>,
            oauth_provider: Arc::new(provider),
            grant_holder_check: Some(
                Arc::clone(&membership) as Arc<dyn crate::domain::ports::GrantHolderCheck>
            ),
            email_codes: Arc::new(FakeEmailCodes::default()) as Arc<dyn EmailCodeProvider>,
            resources: McpResources::new(HARNESS_RESOURCE.to_owned(), CHATGPT_RESOURCE.to_owned()),
            macro_api_tokens: Arc::new(FakeMacroApiTokens),
        }),
        inflight,
        platform,
        fusionauth,
        membership,
        browser: BrowserBinding::generate(),
    };
    let (client_id, tokens) = tokens_for_new_connection(&s).await;
    *s.membership.answer.lock().unwrap() = None;
    let unavailable = s
        .service
        .exchange_token(refresh_request(&client_id, &tokens.refresh_token))
        .await;
    assert!(matches!(
        unavailable,
        Err(TokenExchangeError::HolderCheckUnavailable(_))
    ));
    assert!(
        s.fusionauth.revoked("rotated-refresh-token"),
        "the undelivered rotated token is revoked"
    );
}
