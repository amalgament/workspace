//! The fetch path end to end against a local fake server: each login kind,
//! token caching, redirects, time and size limits, private addresses, and
//! no secret in any log line.

use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use uuid::Uuid;
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;
use crate::domain::fetch::FetchServiceImpl;
use crate::domain::models::{
    AuthKind, AuthSettings, FetchError, FetchRequest, Secrets, SignInReason, SignInRefusal,
    StoredConnection,
};
use crate::domain::ports::{ConnectionFetch, SecretSealer};
use crate::outbound::aes_gcm_sealer::AesGcmSealer;
use crate::test_support::{MemoryRepo, TEAM, settings};

/// [`crate::test_support::stored`], reading any one-segment path, which is
/// what these calls use.
fn stored(
    sealer: &Arc<dyn SecretSealer>,
    team: Uuid,
    hosts: &[&str],
    auth: AuthSettings,
    secrets: Option<&Secrets>,
    writes: bool,
) -> StoredConnection {
    let mut row = crate::test_support::stored(sealer, team, hosts, auth, secrets, writes);
    row.connection.read_paths = vec![crate::domain::models::ReadPath {
        path: "/{page}".to_owned(),
        description: "Read a page".to_owned(),
    }];
    row
}

const SECRETS: [&str; 7] = [
    "tok-SECRET-1",
    "hv-SECRET-2",
    "user-SECRET-3",
    "pw-SECRET-4",
    "cid-SECRET-5",
    "cs-SECRET-6",
    "access-SECRET-7",
];

/// Every name resolves to the fake server.
struct ToServer(SocketAddr);

impl Lookup for ToServer {
    fn lookup(
        &self,
        _host: String,
    ) -> std::pin::Pin<Box<dyn Future<Output = std::io::Result<Vec<SocketAddr>>> + Send>> {
        let address = self.0;
        Box::pin(async move { Ok(vec![address]) })
    }
}

fn loopback_too(address: IpAddr) -> bool {
    address.is_loopback() || is_public_address(address)
}

fn transport(server: &MockServer, timeout: Duration, max: usize) -> ReqwestTransport {
    ReqwestTransport::for_tests(
        Arc::new(ToServer(*server.address())),
        loopback_too,
        timeout,
        max,
    )
    .unwrap()
}

fn sealer() -> Arc<dyn SecretSealer> {
    Arc::new(AesGcmSealer::new(&[9; 32]))
}

fn fetcher(
    rows: &[StoredConnection],
    transport: ReqwestTransport,
) -> FetchServiceImpl<MemoryRepo, ReqwestTransport> {
    let repo = MemoryRepo::default();
    for row in rows {
        repo.rows
            .lock()
            .unwrap()
            .insert(row.connection.id, row.clone());
    }
    FetchServiceImpl::new(repo, sealer(), transport)
}

fn get(connection: Uuid, path: &str) -> FetchRequest {
    FetchRequest {
        connection,
        method: None,
        path: path.to_owned(),
        host: None,
        query: None,
        headers: None,
        body: None,
    }
}

async fn fetch(
    fetcher: &FetchServiceImpl<MemoryRepo, ReqwestTransport>,
    request: FetchRequest,
) -> Result<crate::domain::models::FetchResponse, FetchError> {
    let prepared = fetcher.prepare(TEAM, request).await?;
    fetcher.send(prepared).await
}

/// Every log line of this test process, at every level, from every test.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The process-wide log capture. A global subscriber, not a per-thread
/// one: tests on other threads share the call sites, and a per-thread
/// subscriber can lose events to their cached interest.
fn capture() -> Captured {
    static CAPTURED: std::sync::OnceLock<Captured> = std::sync::OnceLock::new();
    CAPTURED
        .get_or_init(|| {
            let captured = Captured::default();
            let writer = captured.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_writer(move || writer.clone())
                .with_ansi(false)
                .finish();
            tracing::subscriber::set_global_default(subscriber).unwrap();
            captured
        })
        .clone()
}

#[tokio::test]
async fn each_login_kind_reaches_the_api_and_no_secret_reaches_a_log() {
    let logs = capture();
    let server = MockServer::start().await;
    let sealer = sealer();
    let bearer = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&Secrets {
            token: Some(SECRETS[0].to_owned()),
            ..Secrets::default()
        }),
        false,
    );
    let keyed = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        AuthSettings {
            header_name: Some("X-Api-Key".to_owned()),
            ..settings(AuthKind::Header)
        },
        Some(&Secrets {
            header_value: Some(SECRETS[1].to_owned()),
            ..Secrets::default()
        }),
        false,
    );
    let basic = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Basic),
        Some(&Secrets {
            username: Some(SECRETS[2].to_owned()),
            password: Some(SECRETS[3].to_owned()),
            ..Secrets::default()
        }),
        false,
    );
    let oauth = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        AuthSettings {
            token_url: Some("https://api.example.com/oauth/token".to_owned()),
            scope: Some("loans".to_owned()),
            ..settings(AuthKind::OauthPassword)
        },
        Some(&Secrets {
            username: Some(SECRETS[2].to_owned()),
            password: Some(SECRETS[3].to_owned()),
            client_id: Some(SECRETS[4].to_owned()),
            client_secret: Some(SECRETS[5].to_owned()),
            ..Secrets::default()
        }),
        false,
    );
    let client = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        AuthSettings {
            token_url: Some("https://api.example.com/oauth/token".to_owned()),
            ..settings(AuthKind::OauthClientCredentials)
        },
        Some(&Secrets {
            client_id: Some(SECRETS[4].to_owned()),
            client_secret: Some(SECRETS[5].to_owned()),
            ..Secrets::default()
        }),
        false,
    );

    Mock::given(method("GET"))
        .and(path("/bearer"))
        .and(header(
            "authorization",
            format!("Bearer {}", SECRETS[0]).as_str(),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"kind": "bearer"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/keyed"))
        .and(header("x-api-key", SECRETS[1]))
        .respond_with(ResponseTemplate::new(200).set_body_string("plain text"))
        .expect(1)
        .mount(&server)
        .await;
    // base64("user-SECRET-3:pw-SECRET-4")
    Mock::given(method("GET"))
        .and(path("/basic"))
        .and(header(
            "authorization",
            "Basic dXNlci1TRUNSRVQtMzpwdy1TRUNSRVQtNA==",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"kind": "basic"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("grant_type=password"))
        .and(body_string_contains("scope=loans"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"access_token": SECRETS[6], "token_type": "bearer", "expires_in": 3600}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("grant_type=client_credentials"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"access_token": SECRETS[6], "expires_in": 3600})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/oauth"))
        .and(header(
            "authorization",
            format!("Bearer {}", SECRETS[6]).as_str(),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"kind": "oauth"})))
        .expect(4)
        .mount(&server)
        .await;

    let fetcher = fetcher(
        &[
            bearer.clone(),
            keyed.clone(),
            basic.clone(),
            oauth.clone(),
            client.clone(),
        ],
        transport(&server, Duration::from_secs(5), 4096),
    );
    let answers = vec![
        fetch(&fetcher, get(bearer.connection.id, "/bearer"))
            .await
            .unwrap(),
        fetch(&fetcher, get(keyed.connection.id, "/keyed"))
            .await
            .unwrap(),
        fetch(&fetcher, get(basic.connection.id, "/basic"))
            .await
            .unwrap(),
        // Two calls each, one token request each: the token is cached.
        fetch(&fetcher, get(oauth.connection.id, "/oauth"))
            .await
            .unwrap(),
        fetch(&fetcher, get(oauth.connection.id, "/oauth"))
            .await
            .unwrap(),
        fetch(&fetcher, get(client.connection.id, "/oauth"))
            .await
            .unwrap(),
        fetch(&fetcher, get(client.connection.id, "/oauth"))
            .await
            .unwrap(),
    ];

    assert_eq!(answers[0].json, Some(json!({"kind": "bearer"})));
    assert_eq!(answers[1].text.as_deref(), Some("plain text"));
    assert_eq!(answers[2].json, Some(json!({"kind": "basic"})));
    assert!(
        answers[3..]
            .iter()
            .all(|answer| answer.json == Some(json!({"kind": "oauth"})))
    );
    let returned = serde_json::to_string(&answers).unwrap();
    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(
        logs.contains("custom connection call"),
        "the calls are logged: {logs}"
    );
    assert!(
        !logs.contains("/bearer") && !logs.contains("/oauth/token"),
        "paths are not logged"
    );
    for secret in SECRETS {
        assert!(!returned.contains(secret), "{secret} reached a response");
        assert!(!logs.contains(secret), "{secret} reached a log");
    }
}

#[tokio::test]
async fn a_new_login_version_or_a_refused_token_fetches_a_new_token() {
    let server = MockServer::start().await;
    let sealer = sealer();
    let mut oauth = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        AuthSettings {
            token_url: Some("https://api.example.com/token".to_owned()),
            ..settings(AuthKind::OauthClientCredentials)
        },
        Some(&Secrets {
            client_id: Some("c".to_owned()),
            client_secret: Some("s".to_owned()),
            ..Secrets::default()
        }),
        false,
    );
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"access_token": "a", "expires_in": 3600})),
        )
        .expect(3)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/expired"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/ok"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let repo_rows = vec![oauth.clone()];
    let fetcher = fetcher(&repo_rows, transport(&server, Duration::from_secs(5), 4096));

    fetch(&fetcher, get(oauth.connection.id, "/ok"))
        .await
        .unwrap();
    fetch(&fetcher, get(oauth.connection.id, "/ok"))
        .await
        .unwrap();
    // A 401 drops the cached token: the next call asks again.
    let refused = fetch(&fetcher, get(oauth.connection.id, "/expired"))
        .await
        .unwrap();
    assert_eq!(refused.status, 401);
    fetch(&fetcher, get(oauth.connection.id, "/ok"))
        .await
        .unwrap();
    // A replaced login has a new version, so its first call asks again.
    oauth.connection.secret_version += 1;
    let replaced = fetcher_with(&fetcher, oauth.clone());
    fetch(replaced, get(oauth.connection.id, "/ok"))
        .await
        .unwrap();
}

fn fetcher_with(
    fetcher: &FetchServiceImpl<MemoryRepo, ReqwestTransport>,
    row: StoredConnection,
) -> &FetchServiceImpl<MemoryRepo, ReqwestTransport> {
    fetcher
        .repo_for_tests()
        .rows
        .lock()
        .unwrap()
        .insert(row.connection.id, row);
    fetcher
}

/// What a password sign-in answered by `token` ends in, with no API call.
async fn refused_sign_in(token: ResponseTemplate) -> FetchError {
    let server = MockServer::start().await;
    let sealer = sealer();
    let oauth = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        AuthSettings {
            token_url: Some("https://api.example.com/token".to_owned()),
            ..settings(AuthKind::OauthPassword)
        },
        Some(&Secrets {
            username: Some("u".to_owned()),
            password: Some("p".to_owned()),
            client_id: Some("c".to_owned()),
            client_secret: Some("s".to_owned()),
            ..Secrets::default()
        }),
        false,
    );
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(token)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let fetcher = fetcher(
        &[oauth.clone()],
        transport(&server, Duration::from_secs(5), 4096),
    );
    fetch(&fetcher, get(oauth.connection.id, "/x"))
        .await
        .unwrap_err()
}

#[tokio::test]
async fn a_refused_token_request_says_its_oauth_error_and_never_its_text() {
    const SECRET_TEXT: &str = "user u-canary at host-canary";
    for (error, reason) in [
        ("invalid_grant", SignInReason::InvalidGrant),
        ("invalid_client", SignInReason::InvalidClient),
        ("invalid_scope", SignInReason::InvalidScope),
        ("unauthorized_client", SignInReason::UnauthorizedClient),
        ("unsupported_grant_type", SignInReason::UnsupportedGrantType),
        ("invalid_request", SignInReason::InvalidRequest),
        ("server_error", SignInReason::Other),
    ] {
        let refused = refused_sign_in(
            ResponseTemplate::new(400)
                .set_body_json(json!({"error": error, "error_description": SECRET_TEXT})),
        )
        .await;
        assert_eq!(
            refused,
            FetchError::SignInRefused(SignInRefusal { reason, code: None }),
            "{error}"
        );
        assert!(!format!("{refused} {refused:?}").contains("canary"));
    }
}

#[tokio::test]
async fn an_adfs_or_entra_code_is_kept_and_nothing_after_it() {
    for (description, code) in [
        (
            "MSIS9659: Invalid 'username' or 'password' for u-canary.",
            Some("MSIS9659"),
        ),
        (
            "AADSTS50126: Error validating credentials for u-canary.",
            Some("AADSTS50126"),
        ),
        ("Error MSIS9659 for u-canary", None),
        ("MSIS: no digits for u-canary", None),
        ("MSIS1234567890123 for u-canary", None),
    ] {
        let refused = refused_sign_in(
            ResponseTemplate::new(400)
                .set_body_json(json!({"error": "invalid_grant", "error_description": description})),
        )
        .await;
        assert_eq!(
            refused,
            FetchError::SignInRefused(SignInRefusal {
                reason: SignInReason::InvalidGrant,
                code: code.map(str::to_owned),
            }),
            "{description}"
        );
        assert!(!format!("{refused} {refused:?}").contains("canary"));
    }
    assert_eq!(
        refused_sign_in(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant",
            "error_description": "MSIS9659: Invalid 'username' or 'password'."
        })))
        .await
        .to_string(),
        "auth_failed: the sign-in host refused this connection's login: the username or \
         password is wrong (invalid_grant, MSIS9659)"
    );
}

#[tokio::test]
async fn a_refusal_that_is_not_an_oauth_error_is_auth_failed() {
    for token in [
        ResponseTemplate::new(401).set_body_string("<p>denied</p>"),
        ResponseTemplate::new(400).set_body_json(json!({"message": "no"})),
        ResponseTemplate::new(400).set_body_json(json!({"error": 7})),
        ResponseTemplate::new(500),
    ] {
        assert_eq!(refused_sign_in(token).await, FetchError::AuthFailed);
    }
}

#[tokio::test]
async fn redirects_are_answered_not_followed() {
    let server = MockServer::start().await;
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&Secrets {
            token: Some("t".to_owned()),
            ..Secrets::default()
        }),
        false,
    );
    Mock::given(path("/moved"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", "http://evil.example.net/steal"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/steal"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let fetcher = fetcher(
        &[row.clone()],
        transport(&server, Duration::from_secs(5), 4096),
    );

    let answer = fetch(&fetcher, get(row.connection.id, "/moved"))
        .await
        .unwrap();

    assert_eq!(answer.status, 302);
    assert!(answer.headers.get("location").is_none());
}

#[tokio::test]
async fn a_slow_api_times_out_and_a_large_answer_is_refused() {
    let server = MockServer::start().await;
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&Secrets {
            token: Some("t".to_owned()),
            ..Secrets::default()
        }),
        false,
    );
    Mock::given(path("/slow"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(3)))
        .mount(&server)
        .await;
    Mock::given(path("/large"))
        .respond_with(ResponseTemplate::new(200).set_body_string("x".repeat(5000)))
        .mount(&server)
        .await;
    let fetcher = fetcher(
        &[row.clone()],
        transport(&server, Duration::from_millis(300), 4096),
    );

    assert_eq!(
        fetch(&fetcher, get(row.connection.id, "/slow"))
            .await
            .unwrap_err(),
        FetchError::Timeout
    );
    assert_eq!(
        fetch(&fetcher, get(row.connection.id, "/large"))
            .await
            .unwrap_err(),
        FetchError::TooLarge(4096)
    );
}

#[tokio::test]
async fn a_name_that_resolves_to_a_private_address_is_never_called() {
    let server = MockServer::start().await;
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&Secrets {
            token: Some("t".to_owned()),
            ..Secrets::default()
        }),
        false,
    );
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    // The production rule: the fake server's loopback address is not public.
    let production_rule = ReqwestTransport::for_tests(
        Arc::new(ToServer(*server.address())),
        is_public_address,
        Duration::from_secs(5),
        4096,
    )
    .unwrap();
    let fetcher = fetcher(&[row.clone()], production_rule);

    let refused = fetch(&fetcher, get(row.connection.id, "/x"))
        .await
        .unwrap_err();

    assert!(
        matches!(refused, FetchError::HostNotAllowed(_)),
        "{refused:?}"
    );
}

#[tokio::test]
async fn a_host_outside_the_allowlist_is_refused_before_any_call() {
    let server = MockServer::start().await;
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&Secrets {
            token: Some("t".to_owned()),
            ..Secrets::default()
        }),
        false,
    );
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let fetcher = fetcher(
        &[row.clone()],
        transport(&server, Duration::from_secs(5), 4096),
    );
    let mut other_host = get(row.connection.id, "/x");
    other_host.host = Some("evil.example.net".to_owned());
    let absolute = get(row.connection.id, "https://evil.example.net/x");

    assert!(matches!(
        fetch(&fetcher, other_host).await,
        Err(FetchError::HostNotAllowed(_))
    ));
    assert!(matches!(
        fetch(&fetcher, absolute).await,
        Err(FetchError::Invalid(_))
    ));
}

/// A split sign-in: data at api.example.com, the sign-in at sso.example.com; both
/// names resolve to the fake server.
fn split_sign_in(sealer: &Arc<dyn SecretSealer>) -> StoredConnection {
    stored(
        sealer,
        TEAM,
        &["api.example.com"],
        AuthSettings {
            token_url: Some("https://sso.example.com/adfs/oauth2/token".to_owned()),
            ..settings(AuthKind::OauthClientCredentials)
        },
        Some(&Secrets {
            client_id: Some("cid-SECRET-w".to_owned()),
            client_secret: Some("cs-SECRET-w".to_owned()),
            ..Secrets::default()
        }),
        false,
    )
}

#[tokio::test]
async fn the_sign_in_goes_to_the_token_host_without_the_callers_headers() {
    let server = MockServer::start().await;
    let sealer = sealer();
    let row = split_sign_in(&sealer);
    Mock::given(method("POST"))
        .and(path("/adfs/oauth2/token"))
        .and(header("host", "sso.example.com"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"access_token": "access-SECRET-w", "expires_in": 3600})),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/data"))
        .and(header("host", "api.example.com"))
        .and(header("authorization", "Bearer access-SECRET-w"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"loans": []})))
        .expect(1)
        .mount(&server)
        .await;
    let fetcher = fetcher(
        std::slice::from_ref(&row),
        transport(&server, Duration::from_secs(5), 4096),
    );
    let mut asked = get(row.connection.id, "/data");
    asked.headers = json!({"User-Agent": "caller-UA-w", "Accept-Language": "fr"})
        .as_object()
        .cloned();

    let answer = fetch(&fetcher, asked).await.unwrap();

    assert_eq!(answer.json, Some(json!({"loans": []})));
    let received = server.received_requests().await.unwrap();
    let sign_in = received
        .iter()
        .find(|request| request.url.path() == "/adfs/oauth2/token")
        .unwrap();
    assert!(sign_in.headers.get("user-agent").is_none());
    assert!(sign_in.headers.get("accept-language").is_none());
    assert!(sign_in.url.query().is_none());
    let body = String::from_utf8(sign_in.body.clone()).unwrap();
    let mut fields: Vec<&str> = body
        .split('&')
        .map(|pair| pair.split('=').next().unwrap())
        .collect();
    fields.sort_unstable();
    assert_eq!(fields, ["client_id", "client_secret", "grant_type"]);
}

#[tokio::test]
async fn a_sign_in_redirect_is_not_followed() {
    let server = MockServer::start().await;
    let sealer = sealer();
    let row = split_sign_in(&sealer);
    Mock::given(path("/adfs/oauth2/token"))
        .respond_with(
            ResponseTemplate::new(307).insert_header("location", "http://evil.example.net/steal"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/steal"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"access_token": "x"})))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let fetcher = fetcher(
        std::slice::from_ref(&row),
        transport(&server, Duration::from_secs(5), 4096),
    );

    assert_eq!(
        fetch(&fetcher, get(row.connection.id, "/data"))
            .await
            .unwrap_err(),
        FetchError::AuthFailed
    );
}
