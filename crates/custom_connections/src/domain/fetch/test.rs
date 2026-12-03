use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use super::*;
use crate::domain::models::AuthSettings;
use crate::domain::ports::OutboundResponse;

use crate::test_support::{MemoryRepo, OTHER_TEAM, TEAM, settings, stored};

/// A transport that answers 200 `{}` and records what it was asked.
#[derive(Clone, Default)]
struct Recorder {
    sent: Arc<Mutex<Vec<OutboundRequest>>>,
}

impl HttpTransport for Recorder {
    async fn send(&self, request: OutboundRequest) -> Result<OutboundResponse, TransportError> {
        self.sent.lock().unwrap().push(request);
        Ok(OutboundResponse {
            status: 200,
            content_type: Some("application/json".to_owned()),
            body: b"{\"ok\":true}".to_vec(),
        })
    }

    fn max_response_bytes(&self) -> usize {
        1024
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(1)
    }
}

fn sealer() -> Arc<dyn SecretSealer> {
    Arc::new(crate::test_support::FakeSealer)
}

fn bearer() -> Secrets {
    Secrets {
        token: Some("tok-SECRET-1".to_owned()),
        ..Secrets::default()
    }
}

fn request(connection: Uuid) -> FetchRequest {
    FetchRequest {
        connection,
        method: None,
        path: "/v1/items".to_owned(),
        host: None,
        query: None,
        headers: None,
        body: None,
    }
}

fn service(
    rows: &[StoredConnection],
    sealer: Arc<dyn SecretSealer>,
) -> (FetchServiceImpl<MemoryRepo, Recorder>, Recorder) {
    let repo = MemoryRepo::default();
    for row in rows {
        repo.rows
            .lock()
            .unwrap()
            .insert(row.connection.id, row.clone());
    }
    let recorder = Recorder::default();
    (
        FetchServiceImpl::new(repo, sealer, recorder.clone()),
        recorder,
    )
}

#[tokio::test]
async fn caller_headers_never_replace_the_login_or_reroute_the_call() {
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    let (service, recorder) = service(std::slice::from_ref(&row), sealer);
    let mut asked = request(row.connection.id);
    asked.headers = json!({
        "Authorization": "Bearer stolen",
        "Cookie": "a=b",
        "Host": "evil.example.net",
        "X-Forwarded-Host": "evil.example.net",
        "Proxy-Authorization": "x",
        "Accept": "application/json",
    })
    .as_object()
    .cloned();

    let prepared = service.prepare(TEAM, asked).await.unwrap();
    service.send(prepared).await.unwrap();

    let sent = recorder.sent.lock().unwrap();
    let headers = &sent[0].headers;
    assert_eq!(
        headers,
        &vec![
            ("accept".to_owned(), "application/json".to_owned()),
            ("authorization".to_owned(), "Bearer tok-SECRET-1".to_owned()),
        ]
    );
    assert_eq!(sent[0].url.as_str(), "https://api.example.com/v1/items");
}

#[tokio::test]
async fn a_write_must_be_a_declared_operation() {
    let sealer = sealer();
    let read_only = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    let writable = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        true,
    );
    let (service, _) = service(&[read_only.clone(), writable.clone()], sealer);
    for (row, allowed) in [(read_only, false), (writable, true)] {
        let mut asked = request(row.connection.id);
        asked.method = Some(FetchMethod::Post);
        asked.body = Some(json!({"a": 1}));
        let prepared = service.prepare(TEAM, asked).await;
        assert_eq!(prepared.is_ok(), allowed);
        if !allowed {
            assert!(matches!(prepared.unwrap_err(), FetchError::Undeclared(_)));
        }
    }
}

#[tokio::test]
async fn another_teams_or_an_unfinished_connection_is_refused_before_any_call() {
    let sealer = sealer();
    let other = stored(
        &sealer,
        OTHER_TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    let unfinished = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        None,
        false,
    );
    let (service, recorder) = service(&[other.clone(), unfinished.clone()], sealer);

    assert_eq!(
        service
            .prepare(TEAM, request(other.connection.id))
            .await
            .unwrap_err(),
        FetchError::NotFound
    );
    assert_eq!(
        service
            .prepare(TEAM, request(unfinished.connection.id))
            .await
            .unwrap_err(),
        FetchError::NotReady
    );
    let teams = RepoConnectionTeams(service.repo_for_tests().clone());
    assert!(!teams.on_team(other.connection.id, TEAM).await.unwrap());
    assert!(teams.on_team(unfinished.connection.id, TEAM).await.unwrap());
    assert!(recorder.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_login_sealed_for_another_row_never_opens() {
    let sealer = sealer();
    let mut row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    let donor = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    row.sealed = donor.sealed.clone();
    let (service, recorder) = service(std::slice::from_ref(&row), sealer);

    let prepared = service
        .prepare(TEAM, request(row.connection.id))
        .await
        .unwrap();
    assert_eq!(
        service.send(prepared).await.unwrap_err(),
        FetchError::Internal
    );
    assert!(recorder.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_header_login_goes_in_its_own_header_only() {
    let sealer = sealer();
    let auth = AuthSettings {
        header_name: Some("X-Api-Key".to_owned()),
        ..settings(AuthKind::Header)
    };
    let secrets = Secrets {
        header_value: Some("key-SECRET".to_owned()),
        ..Secrets::default()
    };
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        auth,
        Some(&secrets),
        false,
    );
    let (service, recorder) = service(std::slice::from_ref(&row), sealer);
    let mut asked = request(row.connection.id);
    asked.headers = json!({"x-api-key": "forged"}).as_object().cloned();

    let prepared = service.prepare(TEAM, asked).await.unwrap();
    service.send(prepared).await.unwrap();

    assert_eq!(
        recorder.sent.lock().unwrap()[0].headers,
        vec![("x-api-key".to_owned(), "key-SECRET".to_owned())]
    );
}

#[tokio::test]
async fn a_connection_at_its_minute_limit_refuses_before_any_call() {
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    let (service, recorder) = service(std::slice::from_ref(&row), sealer);
    service
        .repo_for_tests()
        .calls
        .lock()
        .unwrap()
        .insert(row.connection.id, CALLS_PER_MINUTE);

    let prepared = service
        .prepare(TEAM, request(row.connection.id))
        .await
        .unwrap();
    let refused = service.send(prepared).await;

    assert_eq!(
        refused.unwrap_err(),
        FetchError::RateLimited(CALLS_PER_MINUTE)
    );
    assert!(recorder.sent.lock().unwrap().is_empty());
}

#[test]
fn a_signature_matches_only_its_secret_and_body() {
    use hmac::Mac;
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(b"whsec").unwrap();
    mac.update(b"{\"loan\":1}");
    let raw = mac.finalize().into_bytes();
    let hex_sig = hex::encode(raw);
    let b64_sig = base64::engine::general_purpose::STANDARD.encode(raw);

    let body = b"{\"loan\":1}";
    assert!(signature_matches(
        b"whsec",
        body,
        &hex_sig,
        SignatureEncoding::Hex,
        None
    ));
    assert!(signature_matches(
        b"whsec",
        body,
        &hex_sig.to_uppercase(),
        SignatureEncoding::Hex,
        None
    ));
    assert!(signature_matches(
        b"whsec",
        body,
        &b64_sig,
        SignatureEncoding::Base64,
        None
    ));
    let prefixed = format!("sha256={hex_sig}");
    assert!(signature_matches(
        b"whsec",
        body,
        &prefixed,
        SignatureEncoding::Hex,
        Some("sha256=")
    ));

    assert!(!signature_matches(
        b"other",
        body,
        &hex_sig,
        SignatureEncoding::Hex,
        None
    ));
    assert!(!signature_matches(
        b"whsec",
        b"{\"loan\":2}",
        &hex_sig,
        SignatureEncoding::Hex,
        None
    ));
    assert!(!signature_matches(
        b"whsec",
        body,
        &prefixed,
        SignatureEncoding::Hex,
        None
    ));
    assert!(!signature_matches(
        b"whsec",
        body,
        &hex_sig,
        SignatureEncoding::Hex,
        Some("sha256=")
    ));
    assert!(!signature_matches(
        b"whsec",
        body,
        "not hex",
        SignatureEncoding::Hex,
        None
    ));
    assert!(!signature_matches(
        b"whsec",
        body,
        &hex_sig[..10],
        SignatureEncoding::Hex,
        None
    ));
}

#[tokio::test]
async fn a_signing_secret_never_makes_a_call() {
    let sealer = sealer();
    let secret = Secrets {
        signing_secret: Some("whsec".to_owned()),
        ..Secrets::default()
    };
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::SigningSecret),
        Some(&secret),
        false,
    );
    let (service, recorder) = service(std::slice::from_ref(&row), sealer);
    assert!(matches!(
        service.prepare(TEAM, request(row.connection.id)).await,
        Err(FetchError::Invalid(_))
    ));
    assert!(recorder.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_connection_at_its_daily_cap_says_so_plainly_and_sends_nothing() {
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    let (service, recorder) = service(std::slice::from_ref(&row), sealer);
    let service = service.with_daily_calls(1);

    let first = service
        .prepare(TEAM, request(row.connection.id))
        .await
        .unwrap();
    service.send(first).await.unwrap();
    let second = service
        .prepare(TEAM, request(row.connection.id))
        .await
        .unwrap();
    let refused = service.send(second).await.unwrap_err();

    assert_eq!(refused, FetchError::DailyLimit);
    assert_eq!(
        refused.to_string(),
        "This connection has reached today's limit; it resets at midnight UTC."
    );
    assert_eq!(recorder.sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_stored_messaging_host_is_refused_on_every_call() {
    let sealer = sealer();
    // As if stored before the list named it.
    let row = stored(
        &sealer,
        TEAM,
        &["api.twilio.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        true,
    );
    let (service, recorder) = service(std::slice::from_ref(&row), sealer);

    // A declared change is refused there too.
    let mut post = request(row.connection.id);
    post.method = Some(FetchMethod::Post);
    post.body = Some(json!({"name": "a"}));
    assert_eq!(
        service.prepare(TEAM, post).await.unwrap_err(),
        FetchError::MessagingHost
    );
    let refused = service
        .prepare(TEAM, request(row.connection.id))
        .await
        .unwrap_err();

    assert_eq!(refused, FetchError::MessagingHost);
    assert_eq!(
        refused.to_string(),
        "Sending messages through this app isn't available from a custom connection."
    );
    assert!(recorder.sent.lock().unwrap().is_empty());
}

fn writable_row(sealer: &Arc<dyn SecretSealer>) -> StoredConnection {
    stored(
        sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        true,
    )
}

#[tokio::test]
async fn reads_go_only_to_declared_paths_without_a_body() {
    let sealer = sealer();
    let row = writable_row(&sealer);
    let (service, recorder) = service(std::slice::from_ref(&row), sealer);

    // A declared template with its placeholder filled.
    let mut asked = request(row.connection.id);
    asked.path = "/v1/items/42".to_owned();
    assert!(service.prepare(TEAM, asked).await.is_ok());

    // A GET to an undeclared path.
    let mut asked = request(row.connection.id);
    asked.path = "/v1/messages".to_owned();
    assert!(matches!(
        service.prepare(TEAM, asked).await,
        Err(FetchError::Undeclared(_))
    ));
    // A placeholder that tries to take two segments or step out.
    for path in ["/v1/items/42/send", "/v1/items/..", "/v1/items/a%2Fb"] {
        let mut asked = request(row.connection.id);
        asked.path = path.to_owned();
        assert!(service.prepare(TEAM, asked).await.is_err(), "{path}");
    }
    // A GET with a body.
    let mut asked = request(row.connection.id);
    asked.body = Some(json!({"a": 1}));
    assert!(matches!(
        service.prepare(TEAM, asked).await,
        Err(FetchError::Invalid(_))
    ));
    // A GET naming a person or an action in its query.
    for key in ["phone", "action", "to", "event_type", "sendAction"] {
        let mut asked = request(row.connection.id);
        asked.query = json!({ key: "x" }).as_object().cloned();
        assert!(
            matches!(
                service.prepare(TEAM, asked).await,
                Err(FetchError::Invalid(_))
            ),
            "{key}"
        );
    }
    assert!(recorder.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_write_names_no_one_and_reaches_no_one() {
    let sealer = sealer();
    let mut row = writable_row(&sealer);
    row.connection.operations.push(WriteOperation {
        method: FetchMethod::Post,
        path: "/v1/items/{id}/notify".to_owned(),
        description: "Tell the borrower".to_owned(),
        reaches_people: true,
    });
    let (service, recorder) = service(std::slice::from_ref(&row), sealer);
    let post = |path: &str, body: serde_json::Value| {
        let mut asked = request(row.connection.id);
        asked.method = Some(FetchMethod::Post);
        asked.path = path.to_owned();
        asked.body = Some(body);
        asked
    };

    // An undeclared change.
    assert!(matches!(
        service.prepare(TEAM, post("/v1/other", json!({}))).await,
        Err(FetchError::Undeclared(_))
    ));
    // A declared change that reaches people.
    assert_eq!(
        service
            .prepare(TEAM, post("/v1/items/7/notify", json!({})))
            .await
            .unwrap_err(),
        FetchError::ReachesPeople
    );
    // A declared change whose body names someone to reach, at any depth, is
    // marked for its caller to hold, not refused.
    for body in [
        json!({"email": "x@example.com"}),
        json!({"item": {"contacts": [{"borrowerPhone": "5551234567"}]}}),
    ] {
        let prepared = service
            .prepare(TEAM, post("/v1/items", body.clone()))
            .await
            .expect("prepared");
        assert!(prepared.names_people(), "{body}");
    }
    // A plain declared change passes this check and names nobody.
    let prepared = service
        .prepare(TEAM, post("/v1/items", json!({"name": "a"})))
        .await
        .unwrap();
    assert!(!prepared.names_people());
    assert_eq!(
        prepared.operation(),
        Some(&crate::test_support::test_write())
    );
    assert!(recorder.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn nothing_is_called_until_a_person_confirms() {
    let sealer = sealer();
    let mut row = writable_row(&sealer);
    row.connection.access_confirmed = false;
    let (service, _) = service(std::slice::from_ref(&row), sealer);
    assert_eq!(
        service
            .prepare(TEAM, request(row.connection.id))
            .await
            .unwrap_err(),
        FetchError::NotConfirmed
    );
}

#[test]
fn a_connection_takes_two_thousand_calls_a_utc_day() {
    assert_eq!(CUSTOM_CONNECTION_DAILY_CALLS, 2_000);
    let (service, _) = service(&[], sealer());
    assert_eq!(service.daily_calls, CUSTOM_CONNECTION_DAILY_CALLS);
    assert_eq!(
        FetchError::DailyLimit.to_string(),
        "This connection has reached today's limit; it resets at midnight UTC."
    );
}

#[tokio::test]
async fn only_allowed_headers_reach_the_api_and_no_override_ever_does() {
    let sealer = sealer();
    let row = writable_row(&sealer);
    let (service, recorder) = service(std::slice::from_ref(&row), sealer);
    let headers = json!({
        "X-HTTP-Method-Override": "DELETE",
        "x-http-method": "DELETE",
        "X-Method-Override": "PUT",
        "X-Original-URL": "/admin/send",
        "X-Rewrite-URL": "/admin/send",
        "X-Forwarded-Host": "evil.example.net",
        "Forwarded": "host=evil.example.net",
        "Accept": "application/json",
        "Accept-Language": "en",
        "If-None-Match": "\"v1\"",
        "If-Modified-Since": "Mon, 16 Nov 2026 00:00:00 GMT",
        "User-Agent": "worker",
        "Content-Type": "application/json",
    });
    let mut read = request(row.connection.id);
    read.headers = headers.as_object().cloned();
    let mut write = request(row.connection.id);
    write.method = Some(FetchMethod::Post);
    write.body = Some(json!({"name": "a"}));
    write.headers = headers.as_object().cloned();
    for asked in [read, write] {
        let prepared = service.prepare(TEAM, asked).await.unwrap();
        service.send(prepared).await.unwrap();
    }

    let sent = recorder.sent.lock().unwrap();
    assert_eq!(sent.len(), 2);
    for request in sent.iter() {
        let names: Vec<&str> = request
            .headers
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        for name in &names {
            assert!(
                ALLOWED_HEADERS.contains(name) || *name == "authorization",
                "{name} reached the API"
            );
        }
        for allowed in ALLOWED_HEADERS {
            assert!(names.contains(&allowed), "{allowed} was dropped");
        }
    }
    // The change's body type travels with its body, as JSON.
    assert_eq!(
        sent[1].body.as_ref().map(|(kind, _)| kind.as_str()),
        Some("application/json")
    );
}

#[tokio::test]
async fn a_change_body_is_json_or_form_fields_only() {
    let sealer = sealer();
    let row = writable_row(&sealer);
    let (service, recorder) = service(std::slice::from_ref(&row), sealer);
    let post = |body: serde_json::Value, content_type: Option<&str>| {
        let mut asked = request(row.connection.id);
        asked.method = Some(FetchMethod::Post);
        asked.body = Some(body);
        asked.headers = content_type.map(|kind| {
            json!({ "Content-Type": kind })
                .as_object()
                .cloned()
                .unwrap()
        });
        asked
    };
    // Free text, under any type, is refused.
    for content_type in [None, Some("text/plain"), Some("application/xml")] {
        assert!(
            matches!(
                service
                    .prepare(TEAM, post(json!("call 5550001111 now"), content_type))
                    .await,
                Err(FetchError::Invalid(_))
            ),
            "{content_type:?}"
        );
    }
    // JSON under another type is refused too.
    assert!(matches!(
        service
            .prepare(TEAM, post(json!({"name": "a"}), Some("text/plain")))
            .await,
        Err(FetchError::Invalid(_))
    ));
    // Form fields are read for recipients like JSON. A change naming a
    // person is not refused here: it is marked, and the caller holds it for
    // its person's approval.
    let naming = service
        .prepare(
            TEAM,
            post(
                json!("name=a&mobilePhone=5550001111"),
                Some("application/x-www-form-urlencoded"),
            ),
        )
        .await
        .expect("prepared, marked as naming a person");
    assert!(naming.names_people());
    let prepared = service
        .prepare(
            TEAM,
            post(
                json!("name=a&note=b"),
                Some("application/x-www-form-urlencoded"),
            ),
        )
        .await
        .unwrap();
    service.send(prepared).await.unwrap();
    assert_eq!(recorder.sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn each_denied_host_family_is_refused_on_every_call() {
    for (family, hosts) in crate::test_support::DENIED_HOST_FAMILIES {
        for &host in hosts.iter() {
            let sealer = sealer();
            // As if stored before the list named it.
            let row = stored(
                &sealer,
                TEAM,
                &[host],
                settings(AuthKind::Bearer),
                Some(&bearer()),
                true,
            );
            let (service, recorder) = service(std::slice::from_ref(&row), sealer);
            let mut post = request(row.connection.id);
            post.method = Some(FetchMethod::Post);
            post.body = Some(json!({"name": "a"}));
            for asked in [request(row.connection.id), post] {
                assert_eq!(
                    service.prepare(TEAM, asked).await.unwrap_err(),
                    FetchError::MessagingHost,
                    "{family}: {host}"
                );
            }
            assert!(recorder.sent.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn a_stored_row_with_two_hosts_never_calls() {
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com", "other.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    let (service, recorder) = service(std::slice::from_ref(&row), sealer);
    for host in [None, Some("other.example.com".to_owned())] {
        let mut asked = request(row.connection.id);
        asked.host = host;
        assert!(matches!(
            service.prepare(TEAM, asked).await,
            Err(FetchError::HostNotAllowed(_))
        ));
    }
    assert!(recorder.sent.lock().unwrap().is_empty());
}

#[test]
fn a_login_and_an_outbound_request_are_wiped_when_dropped() {
    let mut secrets = Secrets {
        token: Some("tok-SECRET-1".to_owned()),
        password: Some("pw-SECRET-2".to_owned()),
        ..Secrets::default()
    };
    secrets.wipe();
    assert_eq!(secrets.token.as_deref(), Some(""));
    assert_eq!(secrets.password.as_deref(), Some(""));

    let mut request = OutboundRequest {
        method: FetchMethod::Post,
        url: url::Url::parse("https://api.example.com/x").unwrap(),
        headers: vec![("authorization".to_owned(), "Bearer tok-SECRET-1".to_owned())],
        form: Some(vec![("client_secret".to_owned(), "cs-SECRET-3".to_owned())]),
        body: Some(("application/json".to_owned(), b"{\"a\":1}".to_vec())),
    };
    request.wipe();
    assert!(request.headers.iter().all(|(_, value)| value.is_empty()));
    assert!(
        request
            .form
            .iter()
            .flatten()
            .all(|(_, value)| value.is_empty())
    );
    assert!(request.body.iter().all(|(_, body)| body.is_empty()));
}

/// A transport whose token URL (`/adfs/oauth2/token`) answers `token`, and
/// whose every other path answers 200 `{"ok":true}`; it records each
/// request.
#[derive(Clone)]
struct SignIn {
    sent: Arc<Mutex<Vec<OutboundRequest>>>,
    token: OutboundResponse,
}

impl SignIn {
    fn answering(status: u16, content_type: &str, body: &str) -> Self {
        Self {
            sent: Arc::default(),
            token: OutboundResponse {
                status,
                content_type: Some(content_type.to_owned()),
                body: body.as_bytes().to_vec(),
            },
        }
    }

    fn granting() -> Self {
        Self::answering(
            200,
            "application/json",
            r#"{"access_token":"access-SECRET-u","refresh_token":"refresh-SECRET-u","id_token":"id-SECRET-u","expires_in":3600}"#,
        )
    }
}

impl HttpTransport for SignIn {
    async fn send(&self, request: OutboundRequest) -> Result<OutboundResponse, TransportError> {
        let token = request.url.path() == "/adfs/oauth2/token";
        self.sent.lock().unwrap().push(request);
        Ok(if token {
            self.token.clone()
        } else {
            OutboundResponse {
                status: 200,
                content_type: Some("application/json".to_owned()),
                body: b"{\"ok\":true}".to_vec(),
            }
        })
    }

    fn max_response_bytes(&self) -> usize {
        4096
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(1)
    }
}

fn split_sign_in_login() -> Secrets {
    Secrets {
        username: Some("broker-USER-u".to_owned()),
        password: Some("pw-SECRET-u".to_owned()),
        client_id: Some("cid-SECRET-u".to_owned()),
        client_secret: Some("cs-SECRET-u".to_owned()),
        ..Secrets::default()
    }
}

/// A split sign-in: data at api.example.com, the sign-in at sso.example.com.
fn split_sign_in_row(sealer: &Arc<dyn SecretSealer>) -> StoredConnection {
    let row = stored(
        sealer,
        TEAM,
        &["api.example.com"],
        AuthSettings {
            token_url: Some("https://sso.example.com/adfs/oauth2/token".to_owned()),
            scope: Some("loans".to_owned()),
            ..settings(AuthKind::OauthPassword)
        },
        Some(&split_sign_in_login()),
        false,
    );
    assert_eq!(
        row.connection.token_host.as_deref(),
        Some("sso.example.com")
    );
    row
}

fn sign_in_service(
    rows: &[StoredConnection],
    sealer: Arc<dyn SecretSealer>,
    transport: SignIn,
) -> FetchServiceImpl<MemoryRepo, SignIn> {
    let repo = MemoryRepo::default();
    for row in rows {
        repo.rows
            .lock()
            .unwrap()
            .insert(row.connection.id, row.clone());
    }
    FetchServiceImpl::new(repo, sealer, transport)
}

async fn call(
    service: &FetchServiceImpl<MemoryRepo, SignIn>,
    request: FetchRequest,
) -> Result<FetchResponse, FetchError> {
    let prepared = service.prepare(TEAM, request).await?;
    service.send(prepared).await
}

#[tokio::test]
async fn a_connection_signs_in_at_its_token_host_and_calls_only_its_api_host() {
    let sealer = sealer();
    let row = split_sign_in_row(&sealer);
    let transport = SignIn::granting();
    let service = sign_in_service(std::slice::from_ref(&row), sealer, transport.clone());

    let answer = call(&service, request(row.connection.id)).await.unwrap();

    assert_eq!(answer.json, Some(json!({"ok": true})));
    let sent = transport.sent.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[0].url.as_str(),
        "https://sso.example.com/adfs/oauth2/token"
    );
    assert_eq!(sent[1].url.as_str(), "https://api.example.com/v1/items");
    assert!(sent[1].headers.contains(&(
        "authorization".to_owned(),
        "Bearer access-SECRET-u".to_owned()
    )));
}

#[tokio::test]
async fn worker_fetch_never_reaches_the_token_host() {
    let sealer = sealer();
    let row = split_sign_in_row(&sealer);
    let transport = SignIn::granting();
    let service = sign_in_service(std::slice::from_ref(&row), sealer, transport.clone());

    for host in ["sso.example.com", "SSO.EXAMPLE.COM.", "sso.example.com:443"] {
        let mut asked = request(row.connection.id);
        asked.host = Some(host.to_owned());
        let refused = call(&service, asked).await.unwrap_err();
        assert!(
            matches!(refused, FetchError::HostNotAllowed(_)),
            "{host}: {refused:?}"
        );
    }
    for path in [
        "https://sso.example.com/adfs/oauth2/token",
        "//sso.example.com/adfs/oauth2/token",
        "/adfs/oauth2/token",
    ] {
        let mut asked = request(row.connection.id);
        asked.path = path.to_owned();
        assert!(call(&service, asked).await.is_err(), "{path}");
    }
    assert!(
        transport.sent.lock().unwrap().is_empty(),
        "nothing was sent to either host"
    );
}

#[tokio::test]
async fn the_token_request_carries_no_caller_headers_and_only_the_grant() {
    let sealer = sealer();
    let row = split_sign_in_row(&sealer);
    let transport = SignIn::granting();
    let service = sign_in_service(std::slice::from_ref(&row), sealer, transport.clone());
    let mut asked = request(row.connection.id);
    asked.headers = json!({
        "Accept": "text/csv",
        "Accept-Language": "fr",
        "User-Agent": "caller-UA-x",
        "If-None-Match": "\"etag-x\"",
    })
    .as_object()
    .cloned();
    asked.query = json!({"page": 2}).as_object().cloned();

    call(&service, asked).await.unwrap();

    let sent = transport.sent.lock().unwrap();
    let token = &sent[0];
    assert_eq!(token.method, FetchMethod::Post);
    assert_eq!(
        token.url.as_str(),
        "https://sso.example.com/adfs/oauth2/token"
    );
    assert_eq!(
        token.headers,
        vec![("accept".to_owned(), "application/json".to_owned())]
    );
    assert!(token.body.is_none());
    let names: Vec<&str> = token
        .form
        .as_ref()
        .unwrap()
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "grant_type",
            "username",
            "password",
            "client_id",
            "client_secret",
            "scope"
        ]
    );
    // The caller's headers and query still reach the API call.
    assert!(
        sent[1]
            .headers
            .contains(&("user-agent".to_owned(), "caller-UA-x".to_owned()))
    );
    assert_eq!(sent[1].url.query(), Some("page=2"));
}

#[tokio::test]
async fn the_token_answer_never_reaches_a_worker_result_or_error() {
    const CANARY: &str = "sso-ANSWER-canary";
    let refusals = [
        SignIn::answering(
            400,
            "application/json",
            &format!(r#"{{"error":"invalid_grant","error_description":"{CANARY}"}}"#),
        ),
        SignIn::answering(401, "text/html", &format!("<p>{CANARY}</p>")),
        SignIn::answering(200, "text/html", &format!("<p>{CANARY}</p>")),
        SignIn::answering(
            200,
            "application/json",
            &format!(r#"{{"error":"{CANARY}","access_token":""}}"#),
        ),
        SignIn::answering(
            200,
            "application/json",
            &format!(r#"{{"access_token":"bad\n{CANARY}"}}"#),
        ),
        SignIn::answering(302, "text/plain", CANARY),
        SignIn::answering(
            500,
            "application/json",
            &format!(r#"{{"trace":"{CANARY}"}}"#),
        ),
    ];
    for transport in refusals {
        let sealer = sealer();
        let row = split_sign_in_row(&sealer);
        let service = sign_in_service(std::slice::from_ref(&row), sealer, transport.clone());
        let error = call(&service, request(row.connection.id))
            .await
            .unwrap_err();
        // An OAuth error keeps only its class; the description's text
        // never comes along.
        assert!(matches!(
            error,
            FetchError::AuthFailed | FetchError::SignInRefused(_)
        ));
        assert!(!format!("{error} {error:?}").contains(CANARY));
        assert_eq!(transport.sent.lock().unwrap().len(), 1, "no API call");
    }

    // A granted token: the worker gets only the API's answer, never the
    // token or anything else the sign-in answered.
    let sealer = sealer();
    let row = split_sign_in_row(&sealer);
    let service = sign_in_service(std::slice::from_ref(&row), sealer, SignIn::granting());
    let answer = call(&service, request(row.connection.id)).await.unwrap();
    let returned = serde_json::to_string(&answer).unwrap();
    for secret in ["access-SECRET-u", "refresh-SECRET-u", "id-SECRET-u", "3600"] {
        assert!(!returned.contains(secret), "{secret} reached the worker");
    }
}

#[tokio::test]
async fn token_requests_count_toward_the_connections_caps() {
    let sealer = sealer();
    let row = split_sign_in_row(&sealer);
    let id = row.connection.id;

    // A day of two: the first call takes two (the sign-in and the call).
    let transport = SignIn::granting();
    let service = sign_in_service(
        std::slice::from_ref(&row),
        sealer.clone(),
        transport.clone(),
    )
    .with_daily_calls(2);
    call(&service, request(id)).await.unwrap();
    assert_eq!(service.repo_for_tests().calls.lock().unwrap()[&id], 2);
    assert_eq!(
        call(&service, request(id)).await.unwrap_err(),
        FetchError::DailyLimit
    );
    assert_eq!(transport.sent.lock().unwrap().len(), 2);

    // A day of one: the call's own slot is taken, so the sign-in is refused
    // and nothing is sent.
    let transport = SignIn::granting();
    let service =
        sign_in_service(std::slice::from_ref(&row), sealer, transport.clone()).with_daily_calls(1);
    assert_eq!(
        call(&service, request(id)).await.unwrap_err(),
        FetchError::DailyLimit
    );
    assert!(transport.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_unconfirmed_or_deny_listed_token_host_is_never_called() {
    let sealer = sealer();
    // A row whose token URL moved to another host without the token host
    // changing with it (written outside the service).
    let mut moved = split_sign_in_row(&sealer);
    moved.connection.auth.token_url =
        Some("https://login.example.com/adfs/oauth2/token".to_owned());
    // A row whose token host is deny-listed.
    let mut messaging = split_sign_in_row(&sealer);
    messaging.connection.auth.token_url =
        Some("https://api.twilio.com/adfs/oauth2/token".to_owned());
    messaging.connection.token_host = Some("api.twilio.com".to_owned());
    let transport = SignIn::granting();
    let service = sign_in_service(
        &[moved.clone(), messaging.clone()],
        sealer,
        transport.clone(),
    );

    assert!(matches!(
        call(&service, request(moved.connection.id)).await,
        Err(FetchError::HostNotAllowed(_))
    ));
    assert_eq!(
        call(&service, request(messaging.connection.id))
            .await
            .unwrap_err(),
        FetchError::MessagingHost
    );
    assert!(transport.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_moved_sign_in_host_never_receives_the_stored_login() {
    use crate::domain::models::{ConnectionAccess, ConnectionError};
    use crate::domain::ports::ConnectionService;
    use crate::domain::service::{ConnectionServiceImpl, TOKEN_HOST_CHANGED_REFUSAL};
    use crate::test_support::{Roles, user};

    let sealer = sealer();
    let row = split_sign_in_row(&sealer);
    let id = row.connection.id;
    let transport = SignIn::granting();
    let fetch = sign_in_service(
        std::slice::from_ref(&row),
        sealer.clone(),
        transport.clone(),
    );
    let owners = ConnectionServiceImpl::new(fetch.repo_for_tests().clone(), Roles, sealer);
    let new_host = |token_host: &str| ConnectionAccess {
        read_paths: row.connection.read_paths.clone(),
        operations: Vec::new(),
        token_host: Some(token_host.to_owned()),
    };

    // An owner moves the sign-in to another host and confirms the access
    // again; the login typed for the first host is gone with the move.
    let moved = owners
        .change_token_url(
            &user("alice"),
            id,
            "https://login.example.com/adfs/oauth2/token".to_owned(),
        )
        .await
        .unwrap();
    assert!(!moved.has_secret);
    assert!(!moved.access_confirmed);
    owners
        .confirm_access(&user("alice"), id, new_host("login.example.com"))
        .await
        .unwrap();
    assert_eq!(
        call(&fetch, request(id)).await.unwrap_err(),
        FetchError::NotReady
    );
    assert!(transport.sent.lock().unwrap().is_empty());

    // A login typed on a page that showed the old host, or none, is refused.
    for shown in [
        "sso.example.com".to_owned(),
        "api.example.com".to_owned(),
        String::new(),
    ] {
        let refused = owners
            .replace_secrets(&user("alice"), id, split_sign_in_login(), shown)
            .await;
        assert!(
            matches!(&refused, Err(ConnectionError::Invalid(text)) if text == TOKEN_HOST_CHANGED_REFUSAL),
            "{refused:?}"
        );
    }
    assert!(transport.sent.lock().unwrap().is_empty());

    // Typed again with the new host shown, it signs in there.
    let fresh = Secrets {
        password: Some("pw-SECRET-new".to_owned()),
        ..split_sign_in_login()
    };
    let saved = owners
        .replace_secrets(&user("alice"), id, fresh, "login.example.com".to_owned())
        .await
        .unwrap();
    assert!(saved.has_secret);
    call(&fetch, request(id)).await.unwrap();
    let sent = transport.sent.lock().unwrap();
    assert_eq!(
        sent[0].url.as_str(),
        "https://login.example.com/adfs/oauth2/token"
    );
    let form = sent[0].form.as_ref().unwrap();
    assert!(form.contains(&("password".to_owned(), "pw-SECRET-new".to_owned())));
    assert!(!form.iter().any(|(_, value)| value == "pw-SECRET-u"));
}

#[tokio::test]
async fn a_test_never_signs_in_before_a_person_confirms() {
    let sealer = sealer();
    let mut row = split_sign_in_row(&sealer);
    row.connection.test_path = Some("/v1/me".to_owned());
    row.connection.access_confirmed = false;
    let transport = SignIn::granting();
    let service = sign_in_service(std::slice::from_ref(&row), sealer, transport.clone());

    assert_eq!(
        service
            .prepare_test(TEAM, row.connection.id)
            .await
            .unwrap_err(),
        FetchError::NotConfirmed
    );
    assert!(transport.sent.lock().unwrap().is_empty());

    // Confirmed, the test signs in at the token host and reads its path.
    service
        .repo_for_tests()
        .rows
        .lock()
        .unwrap()
        .get_mut(&row.connection.id)
        .unwrap()
        .connection
        .access_confirmed = true;
    let prepared = service.prepare_test(TEAM, row.connection.id).await.unwrap();
    service.send(prepared).await.unwrap();
    let sent = transport.sent.lock().unwrap();
    assert_eq!(
        sent[0].url.as_str(),
        "https://sso.example.com/adfs/oauth2/token"
    );
    assert_eq!(sent[1].url.as_str(), "https://api.example.com/v1/me");
}

/// A transport that answers with everything it was sent, as a debug or
/// "whoami" route does.
#[derive(Clone, Default)]
struct Echo;

impl HttpTransport for Echo {
    async fn send(&self, request: OutboundRequest) -> Result<OutboundResponse, TransportError> {
        let headers: serde_json::Map<String, serde_json::Value> = request
            .headers
            .iter()
            .map(|(name, value)| (name.clone(), serde_json::Value::String(value.clone())))
            .collect();
        Ok(OutboundResponse {
            status: 200,
            content_type: Some("application/json".to_owned()),
            body: serde_json::to_vec(&json!({"headers": headers, "note": "tok-SECRET-1 again"}))
                .unwrap(),
        })
    }

    fn max_response_bytes(&self) -> usize {
        1 << 20
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(1)
    }
}

#[tokio::test]
async fn an_answer_that_echoes_the_login_is_withheld_whole() {
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    let repo = MemoryRepo::default();
    repo.rows
        .lock()
        .unwrap()
        .insert(row.connection.id, row.clone());
    let service = FetchServiceImpl::new(repo, sealer, Echo);

    let prepared = service
        .prepare(TEAM, request(row.connection.id))
        .await
        .unwrap();
    let refused = service.send(prepared).await.unwrap_err();

    assert!(matches!(refused, FetchError::LoginEchoed), "{refused:?}");
    let shown = refused.to_string();
    assert!(!shown.contains("SECRET"), "{shown}");
    assert_eq!(refused.class(), "login_echoed");
}

/// A transport that answers a fixed body, whatever it was sent.
#[derive(Clone)]
struct Answer(&'static str, &'static str);

impl HttpTransport for Answer {
    async fn send(&self, _request: OutboundRequest) -> Result<OutboundResponse, TransportError> {
        Ok(OutboundResponse {
            status: 200,
            content_type: Some(self.0.to_owned()),
            body: self.1.as_bytes().to_vec(),
        })
    }

    fn max_response_bytes(&self) -> usize {
        1 << 20
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(1)
    }
}

#[tokio::test]
async fn an_escaped_encoded_or_split_login_withholds_the_answer_whatever_the_content_type() {
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    // "tok-SECRET-1" escaped in JSON, URL-encoded (in part), base64,
    // split across fields, NDJSON, under a text type, and in the content
    // type itself.
    for (content_type, body) in [
        ("application/json", "{\"echo\":\"\\u0074ok-SECRET-1\"}"),
        ("text/plain", "token=tok-SECRET-1&x=1"),
        ("text/plain", "{\"echo\":\"tok\\u002dSECRET-1\"}"),
        (
            "application/x-www-form-urlencoded",
            "Authorization=Bearer+tok-SECRET-1",
        ),
        ("text/plain", "%74ok%2DSECRET-1"),
        ("application/json", "{\"b\":\"dG9rLVNFQ1JFVC0x\"}"),
        ("application/json", "{\"a\":\"tok-SE\",\"b\":\"CRET-1\"}"),
        (
            "application/x-ndjson",
            "{\"a\":1}\n{\"echo\":\"tok-SECRET-1\"}\n",
        ),
        ("text/plain; echo=tok-SECRET-1", "{}"),
    ] {
        let repo = MemoryRepo::default();
        repo.rows
            .lock()
            .unwrap()
            .insert(row.connection.id, row.clone());
        let service = FetchServiceImpl::new(repo, sealer.clone(), Answer(content_type, body));
        let prepared = service
            .prepare(TEAM, request(row.connection.id))
            .await
            .unwrap();
        let outcome = service.send(prepared).await;
        assert!(
            matches!(outcome, Err(FetchError::LoginEchoed)),
            "{content_type}: {body}: {outcome:?}"
        );
    }
}

#[tokio::test]
async fn a_short_login_stored_before_the_rule_withholds_any_answer_holding_it() {
    let sealer = sealer();
    let short = Secrets {
        token: Some("abc".to_owned()),
        ..Secrets::default()
    };
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&short),
        false,
    );
    for (body, withheld) in [
        ("{\"x\":\"xxabcxx\"}", true),
        ("{\"x\":\"nothing here\"}", false),
    ] {
        let repo = MemoryRepo::default();
        repo.rows
            .lock()
            .unwrap()
            .insert(row.connection.id, row.clone());
        let service = FetchServiceImpl::new(repo, sealer.clone(), Answer("application/json", body));
        let prepared = service
            .prepare(TEAM, request(row.connection.id))
            .await
            .unwrap();
        let outcome = service.send(prepared).await;
        assert_eq!(
            matches!(outcome, Err(FetchError::LoginEchoed)),
            withheld,
            "{body}: {outcome:?}"
        );
    }
}

#[tokio::test]
async fn a_reordered_or_unicode_spaced_login_withholds_the_answer() {
    let sealer = sealer();
    let row = stored(
        &sealer,
        TEAM,
        &["api.example.com"],
        settings(AuthKind::Bearer),
        Some(&bearer()),
        false,
    );
    for body in [
        "{\"z\":\"tok-SE\",\"a\":\"CRET-1\"}",
        "{\"echo\":\"tok-SE\\u00a0CRET-1\"}",
        "tok-SE\u{200B}CRET-1",
    ] {
        let repo = MemoryRepo::default();
        repo.rows
            .lock()
            .unwrap()
            .insert(row.connection.id, row.clone());
        let service = FetchServiceImpl::new(repo, sealer.clone(), Answer("application/json", body));
        let prepared = service
            .prepare(TEAM, request(row.connection.id))
            .await
            .unwrap();
        let outcome = service.send(prepared).await;
        assert!(
            matches!(outcome, Err(FetchError::LoginEchoed)),
            "{body}: {outcome:?}"
        );
    }
}

#[tokio::test]
async fn an_ordinary_basic_login_does_not_withhold_answers_that_name_the_user() {
    let sealer = sealer();
    for (username, password, body, withheld) in [
        // A 7-byte password saved before the 8-byte rule is still looked for.
        (
            "owner.example.admin",
            "hunter2",
            "{\"echo\":\"hunter2\"}",
            true,
        ),
        // A long username with a real password names the person.
        (
            "owner.example.admin",
            "hunter2-hunter2",
            "{\"user\":\"owner.example.admin\"}",
            false,
        ),
        // A key sent as the username with a placeholder password is the credential.
        (
            "key-0123456789abcdef",
            "x",
            "{\"user\":\"key-0123456789abcdef\"}",
            true,
        ),
        // A password long enough to stand alone is looked for alone.
        (
            "owner.example.admin",
            "hunter2-hunter2",
            "{\"echo\":\"hunter2-hunter2\"}",
            true,
        ),
    ] {
        let login = Secrets {
            username: Some(username.to_owned()),
            password: Some(password.to_owned()),
            ..Secrets::default()
        };
        let row = stored(
            &sealer,
            TEAM,
            &["api.example.com"],
            settings(AuthKind::Basic),
            Some(&login),
            false,
        );
        let repo = MemoryRepo::default();
        repo.rows
            .lock()
            .unwrap()
            .insert(row.connection.id, row.clone());
        let service = FetchServiceImpl::new(repo, sealer.clone(), Answer("application/json", body));
        let prepared = service
            .prepare(TEAM, request(row.connection.id))
            .await
            .unwrap();
        let outcome = service.send(prepared).await;
        assert_eq!(
            matches!(outcome, Err(FetchError::LoginEchoed)),
            withheld,
            "{username}/{password}: {body}: {outcome:?}"
        );
    }
}
