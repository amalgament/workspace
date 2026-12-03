use std::sync::Arc;

use super::*;
use crate::domain::models::{FetchMethod, ReadPath, WriteOperation};
use crate::domain::ports::NoSealer;
use crate::test_support::{FakeSealer, MemoryRepo, Roles, TEAM, user};

fn service(repo: &MemoryRepo) -> ConnectionServiceImpl<MemoryRepo, Roles> {
    ConnectionServiceImpl::new(repo.clone(), Roles, Arc::new(FakeSealer))
}

fn lender() -> NewConnection {
    NewConnection {
        name: "Lender API".to_owned(),
        hosts: vec!["api.example.com".to_owned()],
        auth: AuthSettings {
            kind: AuthKind::OauthPassword,
            header_name: None,
            token_url: Some("https://api.example.com/oauth/token".to_owned()),
            scope: Some("read".to_owned()),
        },
        read_paths: vec![ReadPath {
            path: "/loans/{id}/conditions".to_owned(),
            description: "Look up a loan's conditions".to_owned(),
        }],
        operations: vec![
            WriteOperation {
                method: FetchMethod::Post,
                path: "/loans/{id}/conditions/{conditionId}/clear".to_owned(),
                description: "Mark a loan condition cleared".to_owned(),
                reaches_people: false,
            },
            WriteOperation {
                method: FetchMethod::Post,
                path: "/loans/{id}/borrower-notices".to_owned(),
                description: "Notify the borrower".to_owned(),
                reaches_people: true,
            },
        ],
        field_guides: Vec::new(),
        test_path: None,
    }
}

fn lender_login() -> Secrets {
    Secrets {
        username: Some("broker-USER-x".to_owned()),
        password: Some("pw-SECRET-x".to_owned()),
        client_id: Some("cid-SECRET-x".to_owned()),
        client_secret: Some("cs-SECRET-x".to_owned()),
        ..Secrets::default()
    }
}

const SECRET_MARKERS: [&str; 4] = [
    "broker-USER-x",
    "pw-SECRET-x",
    "cid-SECRET-x",
    "cs-SECRET-x",
];

fn assert_no_secrets(text: &str) {
    for marker in SECRET_MARKERS {
        assert!(!text.contains(marker), "{marker} leaked into {text}");
    }
}

#[tokio::test]
async fn an_owner_creates_and_lists_without_ever_seeing_the_login() {
    let repo = MemoryRepo::default();
    let service = service(&repo);

    let created = service
        .create(&user("alice"), lender(), Some(lender_login()))
        .await
        .unwrap();
    let listed = service.list(&user("alice")).await.unwrap();

    assert!(created.connection.has_secret);
    assert_eq!(
        created.secrets_path,
        format!("/app/connect/custom/{}", created.connection.id)
    );
    assert_no_secrets(&serde_json::to_string(&created).unwrap());
    assert_no_secrets(&serde_json::to_string(&listed).unwrap());
    assert_no_secrets(&format!("{created:?} {listed:?}"));
    let stored = repo.rows.lock().unwrap().values().next().cloned().unwrap();
    assert_no_secrets(&format!("{stored:?}"));
    assert_no_secrets(&String::from_utf8_lossy(stored.sealed.as_deref().unwrap()));
    assert_eq!(listed.len(), 1);
}

#[tokio::test]
async fn only_a_teams_owners_and_admins_manage_its_connections() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    assert!(matches!(
        service.create(&user("bob"), lender(), None).await,
        Err(ConnectionError::Forbidden)
    ));
    assert!(matches!(
        service.create(&user("dana"), lender(), None).await,
        Err(ConnectionError::NoTeam)
    ));
    let created = service
        .create(&user("alice"), lender(), None)
        .await
        .unwrap();
    let id = created.connection.id;
    assert!(matches!(
        service.list(&user("bob")).await,
        Err(ConnectionError::Forbidden)
    ));
    assert!(matches!(
        service
            .replace_secrets(
                &user("bob"),
                id,
                lender_login(),
                "api.example.com".to_owned()
            )
            .await,
        Err(ConnectionError::Forbidden)
    ));
    assert!(matches!(
        service.delete(&user("bob"), id).await,
        Err(ConnectionError::Forbidden)
    ));
    // Another team's owner does not find it.
    assert!(matches!(
        service.delete(&user("carol"), id).await,
        Err(ConnectionError::NotFound)
    ));
    assert!(matches!(
        service.get(&user("carol"), id).await,
        Err(ConnectionError::NotFound)
    ));
}

#[tokio::test]
async fn a_started_connection_gets_its_login_later_and_its_version_moves() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    let created = service
        .create(&user("alice"), lender(), None)
        .await
        .unwrap();
    assert!(!created.connection.has_secret);

    let replaced = service
        .replace_secrets(
            &user("alice"),
            created.connection.id,
            lender_login(),
            "api.example.com".to_owned(),
        )
        .await
        .unwrap();

    assert!(replaced.has_secret);
    let version = repo.rows.lock().unwrap()[&created.connection.id]
        .connection
        .secret_version;
    assert_eq!(version, 1);
    service
        .delete(&user("alice"), created.connection.id)
        .await
        .unwrap();
    assert!(repo.rows.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_host_that_only_starts_connections_never_stores_a_login() {
    let repo = MemoryRepo::default();
    let service = ConnectionServiceImpl::new(repo.clone(), Roles, Arc::new(NoSealer));
    assert!(service.create(&user("alice"), lender(), None).await.is_ok());
    let mut other = lender();
    other.name = "Other".to_owned();
    assert!(matches!(
        service
            .create(&user("alice"), other, Some(lender_login()))
            .await,
        Err(ConnectionError::Internal(_))
    ));
}

#[tokio::test]
async fn names_are_unique_per_team() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    service
        .create(&user("alice"), lender(), None)
        .await
        .unwrap();
    let mut again = lender();
    again.name = "lender api".to_owned();
    assert!(matches!(
        service.create(&user("alice"), again, None).await,
        Err(ConnectionError::NameTaken(_))
    ));
    let _ = TEAM;
}

#[test]
fn settings_fit_their_kind() {
    let hosts = "api.example.com";
    // A sign-in on another host is kept as the connection's token host.
    let oauth_elsewhere = AuthSettings {
        token_url: Some("https://SSO.Example.com./token".to_owned()),
        ..lender().auth
    };
    let (kept, token_host) = check_settings(&oauth_elsewhere, hosts).unwrap();
    assert_eq!(
        kept.token_url.as_deref(),
        Some("https://sso.example.com/token")
    );
    assert_eq!(token_host.as_deref(), Some("sso.example.com"));
    let (_, same_host) = check_settings(&lender().auth, hosts).unwrap();
    assert_eq!(same_host, None);
    let header_without_name = AuthSettings {
        kind: AuthKind::Header,
        header_name: None,
        token_url: None,
        scope: None,
    };
    assert!(check_settings(&header_without_name, hosts).is_err());
    let cookie_header = AuthSettings {
        header_name: Some("Cookie".to_owned()),
        ..header_without_name.clone()
    };
    assert!(check_settings(&cookie_header, hosts).is_err());
    let bearer_with_token_url = AuthSettings {
        kind: AuthKind::Bearer,
        header_name: None,
        token_url: Some("https://api.example.com/token".to_owned()),
        scope: None,
    };
    assert!(check_settings(&bearer_with_token_url, hosts).is_err());
}

#[test]
fn a_login_has_exactly_the_fields_its_kind_uses() {
    let bearer = Secrets {
        token: Some("tok-12345678".to_owned()),
        ..Secrets::default()
    };
    assert!(check_secrets(AuthKind::Bearer, &bearer).is_ok());
    assert!(check_secrets(AuthKind::Basic, &bearer).is_err());
    let with_newline = Secrets {
        token: Some("t\r\nX-Evil: 1".to_owned()),
        ..Secrets::default()
    };
    assert!(check_secrets(AuthKind::Bearer, &with_newline).is_err());
    let mut extra = lender_login();
    extra.token = Some("t".to_owned());
    assert!(check_secrets(AuthKind::OauthPassword, &extra).is_err());
    let mut no_secret = lender_login();
    no_secret.client_secret = None;
    assert!(check_secrets(AuthKind::OauthPassword, &no_secret).is_ok());
    assert!(check_secrets(AuthKind::OauthClientCredentials, &no_secret).is_err());
}

#[test]
fn a_credential_of_its_own_is_at_least_eight_bytes_but_a_password_is_not() {
    let short = |token: &str| Secrets {
        token: Some(token.to_owned()),
        ..Secrets::default()
    };
    assert!(check_secrets(AuthKind::Bearer, &short("1234567")).is_err());
    assert!(check_secrets(AuthKind::Bearer, &short("12345678")).is_ok());
    let header = Secrets {
        header_value: Some("abc".to_owned()),
        ..Secrets::default()
    };
    assert!(check_secrets(AuthKind::Header, &header).is_err());
    let signing = Secrets {
        signing_secret: Some("whsec".to_owned()),
        ..Secrets::default()
    };
    assert!(check_secrets(AuthKind::SigningSecret, &signing).is_err());
    // A key sent as the username with a placeholder password stays allowed.
    let basic = Secrets {
        username: Some("key-0123456789abcdef".to_owned()),
        password: Some("x".to_owned()),
        ..Secrets::default()
    };
    assert!(check_secrets(AuthKind::Basic, &basic).is_ok());
    let basic_with = |username: &str, password: &str| Secrets {
        username: Some(username.to_owned()),
        password: Some(password.to_owned()),
        ..Secrets::default()
    };
    // A password is at least 8 bytes; a placeholder only with a key username.
    assert!(check_secrets(AuthKind::Basic, &basic_with("owner@example.com", "hunter2")).is_err());
    assert!(check_secrets(AuthKind::Basic, &basic_with("owner@example.com", "x")).is_err());
    assert!(check_secrets(AuthKind::Basic, &basic_with("key-0123456789abcdef", "pass")).is_err());
    assert!(
        check_secrets(
            AuthKind::Basic,
            &basic_with("owner@example.com", "hunter2-hunter2")
        )
        .is_ok()
    );
    let mut oauth = lender_login();
    oauth.password = Some("x".to_owned());
    assert!(check_secrets(AuthKind::OauthPassword, &oauth).is_err());
}

fn guide(field: SecretField, label: &str, instructions: &str, help: Option<&str>) -> FieldGuide {
    FieldGuide {
        field,
        label: label.to_owned(),
        instructions: instructions.to_owned(),
        help_url: help.map(str::to_owned),
    }
}

#[test]
fn field_guides_are_plain_text_for_the_kinds_fields() {
    let hosts = vec!["api.example.com".to_owned(), "sso.example.com".to_owned()];
    let ok = check_guides(
        AuthKind::OauthPassword,
        &[guide(
            SecretField::ClientSecret,
            "Client Secret",
            "In the app, open Settings, then Integrations,\nand copy the code labeled Client Secret.",
            Some("https://sso.example.com/help/integrations"),
        )],
        &hosts,
    );
    assert!(ok.is_ok(), "{ok:?}");
    for bad in [
        guide(SecretField::Password, "<b>Password</b>", "Copy it.", None),
        guide(
            SecretField::Password,
            "Password",
            "See https://evil.example.net now",
            None,
        ),
        guide(
            SecretField::Password,
            "Password",
            "Go to www.evil.example.net",
            None,
        ),
        guide(SecretField::Password, "Password", "[click](here)", None),
        guide(SecretField::Password, "", "Copy it.", None),
        guide(SecretField::Password, "Password", &"x".repeat(601), None),
        guide(
            SecretField::Password,
            "Password",
            "Copy it.",
            Some("https://evil.example.net/help"),
        ),
        guide(
            SecretField::Password,
            "Password",
            "Copy it.",
            Some("http://api.example.com/help"),
        ),
        guide(
            SecretField::Password,
            "Password",
            "Copy it.",
            Some("javascript:alert(1)"),
        ),
        guide(SecretField::Token, "Code", "Copy it.", None),
    ] {
        assert!(
            check_guides(AuthKind::OauthPassword, std::slice::from_ref(&bad), &hosts).is_err(),
            "{bad:?} should be refused"
        );
    }
    let twice = [
        guide(SecretField::Password, "Password", "Copy it.", None),
        guide(SecretField::Password, "Password", "Copy it.", None),
    ];
    assert!(check_guides(AuthKind::OauthPassword, &twice, &hosts).is_err());
}

#[test]
fn a_test_path_is_a_path_on_the_first_host() {
    let hosts = vec!["api.example.com".to_owned()];
    assert_eq!(
        check_test_path(Some("/v1/me"), &hosts).unwrap(),
        Some("/v1/me".to_owned())
    );
    assert_eq!(check_test_path(None, &hosts).unwrap(), None);
    assert!(check_test_path(Some("/v1/send"), &hosts).is_err());
    for bad in [
        "https://evil.example.net/me",
        "//evil.example.net",
        "v1/me",
        "/me?x=1",
    ] {
        assert!(check_test_path(Some(bad), &hosts).is_err(), "{bad}");
    }
}

/// Answers every call with one status and a body the person must never see.
#[derive(Clone)]
struct Status(u16);

impl crate::domain::ports::HttpTransport for Status {
    async fn send(
        &self,
        _request: crate::domain::ports::OutboundRequest,
    ) -> Result<crate::domain::ports::OutboundResponse, crate::domain::ports::TransportError> {
        Ok(crate::domain::ports::OutboundResponse {
            status: self.0,
            content_type: Some("application/json".to_owned()),
            body: br#"{"error":"raw-api-detail"}"#.to_vec(),
        })
    }

    fn max_response_bytes(&self) -> usize {
        1024
    }

    fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(1)
    }
}

#[tokio::test]
async fn testing_answers_only_whether_the_login_was_accepted() {
    for (status, outcome) in [
        (200, TestOutcome::Connected),
        (401, TestOutcome::Refused),
        (403, TestOutcome::Refused),
        (404, TestOutcome::Unexpected),
        (500, TestOutcome::Unexpected),
    ] {
        let repo = MemoryRepo::default();
        let sealer: Arc<dyn crate::domain::ports::SecretSealer> = Arc::new(FakeSealer);
        let fetch = crate::domain::fetch::FetchServiceImpl::new(
            repo.clone(),
            sealer.clone(),
            Status(status),
        );
        let service =
            ConnectionServiceImpl::new(repo.clone(), Roles, sealer).with_fetch(Arc::new(fetch));
        // A pasted code, so the one call is the test itself.
        let mut request = lender();
        request.auth = AuthSettings {
            kind: AuthKind::Bearer,
            header_name: None,
            token_url: None,
            scope: None,
        };
        request.test_path = Some("/v1/me".to_owned());
        let code = Secrets {
            token: Some("code-SECRET".to_owned()),
            ..Secrets::default()
        };
        let created = service
            .create(&user("alice"), request, Some(code))
            .await
            .unwrap();
        // Nothing signs in, not even a test, before a person confirms it.
        assert_eq!(
            service
                .test(&user("alice"), created.connection.id)
                .await
                .unwrap()
                .outcome,
            TestOutcome::NotConfirmed
        );
        service
            .confirm_access(&user("alice"), created.connection.id, keep_reads(None))
            .await
            .unwrap();

        let tested = service
            .test(&user("alice"), created.connection.id)
            .await
            .unwrap();

        assert_eq!(tested.outcome, outcome, "status {status}");
        assert!(
            !serde_json::to_string(&tested)
                .unwrap()
                .contains("raw-api-detail")
        );
    }
}

/// Answers every call with the headers it was sent, as an echo route does.
#[derive(Clone)]
struct EchoHeaders;

impl crate::domain::ports::HttpTransport for EchoHeaders {
    async fn send(
        &self,
        request: crate::domain::ports::OutboundRequest,
    ) -> Result<crate::domain::ports::OutboundResponse, crate::domain::ports::TransportError> {
        let headers: serde_json::Map<String, serde_json::Value> = request
            .headers
            .iter()
            .map(|(name, value)| (name.clone(), serde_json::Value::String(value.clone())))
            .collect();
        Ok(crate::domain::ports::OutboundResponse {
            status: 200,
            content_type: Some("application/json".to_owned()),
            body: serde_json::to_vec(&serde_json::json!({ "headers": headers }))
                .unwrap_or_default(),
        })
    }

    fn max_response_bytes(&self) -> usize {
        1 << 20
    }

    fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(1)
    }
}

#[tokio::test]
async fn a_test_whose_answer_echoes_the_login_says_so_not_unreachable() {
    let repo = MemoryRepo::default();
    let sealer: Arc<dyn crate::domain::ports::SecretSealer> = Arc::new(FakeSealer);
    let fetch =
        crate::domain::fetch::FetchServiceImpl::new(repo.clone(), sealer.clone(), EchoHeaders);
    let service =
        ConnectionServiceImpl::new(repo.clone(), Roles, sealer).with_fetch(Arc::new(fetch));
    let mut request = lender();
    request.auth = AuthSettings {
        kind: AuthKind::Bearer,
        header_name: None,
        token_url: None,
        scope: None,
    };
    request.test_path = Some("/v1/me".to_owned());
    let code = Secrets {
        token: Some("code-SECRET".to_owned()),
        ..Secrets::default()
    };
    let created = service
        .create(&user("alice"), request, Some(code))
        .await
        .unwrap();
    service
        .confirm_access(&user("alice"), created.connection.id, keep_reads(None))
        .await
        .unwrap();

    let tested = service
        .test(&user("alice"), created.connection.id)
        .await
        .unwrap();

    assert_eq!(tested.outcome, TestOutcome::LoginEchoed);
    let shown = serde_json::to_string(&tested).unwrap();
    assert!(shown.contains("login_echoed"), "{shown}");
    assert!(!shown.contains("code-SECRET"), "{shown}");
}

#[tokio::test]
async fn a_test_needs_a_login_a_path_and_a_manager() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    let mut request = lender();
    request.test_path = Some("/v1/me".to_owned());
    let unfinished = service.create(&user("alice"), request, None).await.unwrap();
    let mut untestable = lender();
    untestable.name = "No test".to_owned();
    let untestable = service
        .create(&user("alice"), untestable, Some(lender_login()))
        .await
        .unwrap();

    assert_eq!(
        service
            .test(&user("alice"), unfinished.connection.id)
            .await
            .unwrap()
            .outcome,
        TestOutcome::NotReady
    );
    assert_eq!(
        service
            .test(&user("alice"), untestable.connection.id)
            .await
            .unwrap()
            .outcome,
        TestOutcome::NotConfigured
    );
    assert!(matches!(
        service.test(&user("bob"), unfinished.connection.id).await,
        Err(ConnectionError::Forbidden)
    ));
}

#[tokio::test]
async fn a_messaging_api_cannot_be_connected() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    let mut request = lender();
    request.hosts = vec!["api.twilio.com".to_owned()];
    request.auth = AuthSettings {
        kind: AuthKind::Bearer,
        header_name: None,
        token_url: None,
        scope: None,
    };
    let refused = service.create(&user("alice"), request, None).await;
    assert!(
        matches!(&refused, Err(ConnectionError::Invalid(text)) if text == "Sending messages through this app isn't available from a custom connection."),
        "{refused:?}"
    );
    let mut lookalike = lender();
    lookalike.name = "Look-alike".to_owned();
    lookalike.hosts = vec!["eviltwilio.com".to_owned()];
    lookalike.auth = AuthSettings {
        kind: AuthKind::Bearer,
        header_name: None,
        token_url: None,
        scope: None,
    };
    assert!(
        service
            .create(&user("alice"), lookalike, None)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn what_the_ai_proposes_waits_for_a_person_to_confirm_it() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    let created = service
        .create(&user("alice"), lender(), None)
        .await
        .unwrap();
    let id = created.connection.id;
    assert!(!created.connection.access_confirmed);
    assert_eq!(created.connection.operations.len(), 2);

    // A member cannot confirm, and nothing new can be added on the way.
    let keep = ConnectionAccess {
        read_paths: lender().read_paths,
        operations: vec![lender().operations[0].clone()],
        token_host: None,
    };
    assert!(matches!(
        service.confirm_access(&user("bob"), id, keep.clone()).await,
        Err(ConnectionError::Forbidden)
    ));
    let mut widened = keep.clone();
    widened.operations[0].reaches_people = true;
    widened.operations[0].path = "/loans/{id}/sms".to_owned();
    assert!(matches!(
        service.confirm_access(&user("alice"), id, widened).await,
        Err(ConnectionError::Invalid(_))
    ));
    let mut relabeled = keep.clone();
    relabeled.operations[0].reaches_people = true;
    assert!(matches!(
        service.confirm_access(&user("alice"), id, relabeled).await,
        Err(ConnectionError::Invalid(_))
    ));

    // The person unticks the change that reaches people.
    let confirmed = service
        .confirm_access(&user("alice"), id, keep)
        .await
        .unwrap();
    assert!(confirmed.access_confirmed);
    assert_eq!(confirmed.operations, vec![lender().operations[0].clone()]);
    assert_eq!(confirmed.read_paths, lender().read_paths);
}

#[tokio::test]
async fn a_proposal_in_technical_words_or_an_unsafe_shape_is_refused() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    let mut technical = lender();
    technical.read_paths[0].description = "GET the conditions endpoint".to_owned();
    assert!(matches!(
        service.create(&user("alice"), technical, None).await,
        Err(ConnectionError::Invalid(_))
    ));
    let mut escaping = lender();
    escaping.read_paths[0].path = "/loans/../admin".to_owned();
    assert!(matches!(
        service.create(&user("alice"), escaping, None).await,
        Err(ConnectionError::Invalid(_))
    ));
}

#[tokio::test]
async fn each_denied_host_family_cannot_be_connected() {
    for (family, hosts) in crate::test_support::DENIED_HOST_FAMILIES {
        for (index, host) in hosts.iter().enumerate() {
            let repo = MemoryRepo::default();
            let service = service(&repo);
            let mut request = lender();
            request.name = format!("{family} {index}");
            request.hosts = vec![(*host).to_owned()];
            request.auth = AuthSettings {
                kind: AuthKind::Bearer,
                header_name: None,
                token_url: None,
                scope: None,
            };
            let refused = service.create(&user("alice"), request, None).await;
            assert!(
                matches!(&refused, Err(ConnectionError::Invalid(text)) if text == crate::domain::hosts::MESSAGING_HOST_REFUSAL),
                "{family}: {host}: {refused:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_connection_reaches_exactly_one_host() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    // Two hosts: the sign-in could go to one the person never saw.
    let mut two = lender();
    two.hosts = vec!["api.example.com".to_owned(), "sso.example.com".to_owned()];
    assert!(matches!(
        service.create(&user("alice"), two, None).await,
        Err(ConnectionError::Invalid(_))
    ));
    // The sign-in host goes in the token URL, never in the hosts list.
    let mut both_listed = lender();
    both_listed.hosts = vec!["api.example.com".to_owned(), "sso.example.com".to_owned()];
    both_listed.auth.token_url = Some("https://sso.example.com/oauth/token".to_owned());
    assert!(matches!(
        service.create(&user("alice"), both_listed, None).await,
        Err(ConnectionError::Invalid(_))
    ));
    // A row stored with two hosts cannot be confirmed.
    let created = service
        .create(&user("alice"), lender(), None)
        .await
        .unwrap();
    let id = created.connection.id;
    repo.rows
        .lock()
        .unwrap()
        .get_mut(&id)
        .unwrap()
        .connection
        .hosts
        .push("sso.example.com".to_owned());
    assert!(matches!(
        service
            .confirm_access(
                &user("alice"),
                id,
                ConnectionAccess {
                    read_paths: lender().read_paths,
                    operations: Vec::new(),
                    token_host: None,
                },
            )
            .await,
        Err(ConnectionError::Invalid(_))
    ));
}

#[tokio::test]
async fn a_team_keeps_at_most_its_limit_of_connections() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    for index in 0..MAX_TEAM_CONNECTIONS {
        let mut request = lender();
        request.name = format!("Lender {index}");
        service.create(&user("alice"), request, None).await.unwrap();
    }
    let mut one_more = lender();
    one_more.name = "One more".to_owned();
    let refused = service.create(&user("alice"), one_more, None).await;
    assert!(
        matches!(&refused, Err(ConnectionError::Invalid(text)) if text == TEAM_CONNECTIONS_REFUSAL),
        "{refused:?}"
    );
    assert_eq!(repo.rows.lock().unwrap().len(), MAX_TEAM_CONNECTIONS);
    // Another team is not held by this one's count.
    let mut elsewhere = lender();
    elsewhere.name = "Elsewhere".to_owned();
    assert!(
        service
            .create(&user("carol"), elsewhere, None)
            .await
            .is_ok()
    );
}

/// A split sign-in: data on one host, the sign-in on another.
fn split_sign_in() -> NewConnection {
    let mut request = lender();
    request.name = "Split sign-in".to_owned();
    request.hosts = vec!["api.example.com".to_owned()];
    request.auth.token_url = Some("https://sso.example.com/adfs/oauth2/token".to_owned());
    request
}

fn keep_reads(token_host: Option<&str>) -> ConnectionAccess {
    ConnectionAccess {
        read_paths: lender().read_paths,
        operations: Vec::new(),
        token_host: token_host.map(str::to_owned),
    }
}

#[tokio::test]
async fn a_connection_that_signs_in_on_another_host_is_accepted_and_confirmed_with_it() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    let created = service
        .create(&user("alice"), split_sign_in(), None)
        .await
        .unwrap();
    let id = created.connection.id;
    assert_eq!(created.connection.hosts, vec!["api.example.com".to_owned()]);
    assert_eq!(
        created.connection.token_host.as_deref(),
        Some("sso.example.com")
    );
    assert_eq!(
        created.connection.token_url.as_deref(),
        Some("https://sso.example.com/adfs/oauth2/token")
    );
    assert!(!created.connection.access_confirmed);

    // Confirming without the token host the page showed confirms nothing.
    let refused = service
        .confirm_access(&user("alice"), id, keep_reads(None))
        .await;
    assert!(
        matches!(&refused, Err(ConnectionError::Invalid(text)) if text == TOKEN_HOST_CHANGED_REFUSAL),
        "{refused:?}"
    );
    let elsewhere = service
        .confirm_access(&user("alice"), id, keep_reads(Some("login.example.com")))
        .await;
    assert!(matches!(elsewhere, Err(ConnectionError::Invalid(_))));
    let confirmed = service
        .confirm_access(&user("alice"), id, keep_reads(Some("SSO.example.com.")))
        .await
        .unwrap();
    assert!(confirmed.access_confirmed);
    assert_eq!(confirmed.token_host.as_deref(), Some("sso.example.com"));
}

#[tokio::test]
async fn changing_the_token_host_unconfirms_the_connection() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    let id = service
        .create(&user("alice"), split_sign_in(), None)
        .await
        .unwrap()
        .connection
        .id;
    service
        .confirm_access(&user("alice"), id, keep_reads(Some("sso.example.com")))
        .await
        .unwrap();

    // A member cannot move the sign-in.
    assert!(matches!(
        service
            .change_token_url(
                &user("bob"),
                id,
                "https://login.example.com/token".to_owned()
            )
            .await,
        Err(ConnectionError::Forbidden)
    ));
    // Another path on the same host keeps the confirmation.
    let same_host = service
        .change_token_url(
            &user("alice"),
            id,
            "https://sso.example.com/v2/token".to_owned(),
        )
        .await
        .unwrap();
    assert!(same_host.access_confirmed);
    // A new host un-confirms until a person confirms it again.
    let moved = service
        .change_token_url(
            &user("alice"),
            id,
            "https://login.example.com/token".to_owned(),
        )
        .await
        .unwrap();
    assert_eq!(moved.token_host.as_deref(), Some("login.example.com"));
    assert!(!moved.access_confirmed);
    // A page read before the move cannot confirm it.
    assert!(matches!(
        service
            .confirm_access(&user("alice"), id, keep_reads(Some("sso.example.com")))
            .await,
        Err(ConnectionError::Invalid(_))
    ));
    // Moving it onto the API host drops the token host, and un-confirms too.
    service
        .confirm_access(&user("alice"), id, keep_reads(Some("login.example.com")))
        .await
        .unwrap();
    let on_api = service
        .change_token_url(
            &user("alice"),
            id,
            "https://api.example.com/token".to_owned(),
        )
        .await
        .unwrap();
    assert_eq!(on_api.token_host, None);
    assert!(!on_api.access_confirmed);
    // The same rules as when it was made.
    for refused in [
        "https://api.twilio.com/token",
        "https://sso.example.com:8443/token",
        "https://u:p@sso.example.com/token",
        "https://sso.example.com/token?x=1",
    ] {
        assert!(matches!(
            service
                .change_token_url(&user("alice"), id, refused.to_owned())
                .await,
            Err(ConnectionError::Invalid(_))
        ));
    }
}

#[tokio::test]
async fn a_disguised_deny_listed_ip_or_private_token_host_cannot_be_connected() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    for url in crate::test_support::DISGUISED_TOKEN_URLS {
        let mut request = split_sign_in();
        request.auth.token_url = Some(url.to_owned());
        assert!(
            matches!(
                service.create(&user("alice"), request, None).await,
                Err(ConnectionError::Invalid(_))
            ),
            "{url} should be refused"
        );
    }
    for url in [
        "https://user:pw@sso.example.com/token",
        "https://sso.example.com:8443/token",
        "https://sso.example.com/token?client=x",
    ] {
        let mut request = split_sign_in();
        request.auth.token_url = Some(url.to_owned());
        assert!(
            matches!(
                service.create(&user("alice"), request, None).await,
                Err(ConnectionError::Invalid(_))
            ),
            "{url} should be refused"
        );
    }
    assert!(repo.rows.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_new_token_host_clears_the_login_until_it_is_typed_for_that_host() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    let created = service
        .create(&user("alice"), split_sign_in(), Some(lender_login()))
        .await
        .unwrap();
    let id = created.connection.id;
    assert!(created.connection.has_secret);
    let version = || repo.rows.lock().unwrap()[&id].connection.secret_version;
    let start = version();

    // Another path on the same host keeps the login.
    let same_host = service
        .change_token_url(
            &user("alice"),
            id,
            "https://sso.example.com/v2/token".to_owned(),
        )
        .await
        .unwrap();
    assert!(same_host.has_secret);
    assert_eq!(version(), start);

    // Another host clears it: a stored password is never sent there.
    let moved = service
        .change_token_url(
            &user("alice"),
            id,
            "https://login.example.com/token".to_owned(),
        )
        .await
        .unwrap();
    assert!(!moved.has_secret);
    assert!(repo.rows.lock().unwrap()[&id].sealed.is_none());
    assert_eq!(version(), start + 1);

    // A login from a page that showed the old host, the API host, or no
    // host is refused and stores nothing.
    for shown in ["sso.example.com", "api.example.com", "", "  "] {
        let shown = shown.to_owned();
        let refused = service
            .replace_secrets(&user("alice"), id, lender_login(), shown)
            .await;
        assert!(
            matches!(&refused, Err(ConnectionError::Invalid(text)) if text == TOKEN_HOST_CHANGED_REFUSAL),
            "{refused:?}"
        );
    }
    assert!(repo.rows.lock().unwrap()[&id].sealed.is_none());
    // A member still cannot type it.
    assert!(matches!(
        service
            .replace_secrets(
                &user("bob"),
                id,
                lender_login(),
                "login.example.com".to_owned()
            )
            .await,
        Err(ConnectionError::Forbidden)
    ));
    let typed = service
        .replace_secrets(
            &user("alice"),
            id,
            lender_login(),
            "LOGIN.example.com.".to_owned(),
        )
        .await
        .unwrap();
    assert!(typed.has_secret);
    assert_eq!(version(), start + 2);

    // Moving the sign-in onto the API host is a new host too.
    let on_api = service
        .change_token_url(
            &user("alice"),
            id,
            "https://api.example.com/token".to_owned(),
        )
        .await
        .unwrap();
    assert!(!on_api.has_secret);
    // Its sign-in host is now the API host: a page that showed the separate
    // host is refused, one that shows the API host is taken.
    for stale in ["login.example.com", "sso.example.com", ""] {
        assert!(matches!(
            service
                .replace_secrets(&user("alice"), id, lender_login(), stale.to_owned())
                .await,
            Err(ConnectionError::Invalid(_))
        ));
    }
    assert!(
        service
            .replace_secrets(
                &user("alice"),
                id,
                lender_login(),
                "api.example.com".to_owned()
            )
            .await
            .unwrap()
            .has_secret
    );
}

fn members_service(repo: &MemoryRepo) -> ConnectionServiceImpl<MemoryRepo, Roles> {
    service(repo).with_members_creating(true)
}

#[tokio::test]
async fn with_members_creating_a_member_makes_and_manages_their_own_connection() {
    let repo = MemoryRepo::default();
    let service = members_service(&repo);

    let created = service
        .create(&user("bob"), lender(), Some(lender_login()))
        .await
        .unwrap();
    let id = created.connection.id;

    // Any member of the team sees it; nobody outside the team does.
    assert_eq!(service.list(&user("erin")).await.unwrap().len(), 1);
    assert!(service.get(&user("bob"), id).await.is_ok());
    assert!(matches!(
        service.get(&user("carol"), id).await,
        Err(ConnectionError::NotFound)
    ));
    assert!(matches!(
        service.create(&user("dana"), lender(), None).await,
        Err(ConnectionError::NoTeam)
    ));
    // Its creator types the login and tests it.
    assert!(
        service
            .replace_secrets(
                &user("bob"),
                id,
                lender_login(),
                "api.example.com".to_owned()
            )
            .await
            .is_ok()
    );
    assert!(service.test(&user("bob"), id).await.is_ok());
    // Another member does not manage it.
    assert!(matches!(
        service
            .replace_secrets(
                &user("erin"),
                id,
                lender_login(),
                "api.example.com".to_owned()
            )
            .await,
        Err(ConnectionError::Forbidden)
    ));
    assert!(matches!(
        service.delete(&user("erin"), id).await,
        Err(ConnectionError::Forbidden)
    ));
    assert!(matches!(
        service
            .change_token_url(
                &user("erin"),
                id,
                "https://api.example.com/oauth/token2".to_owned()
            )
            .await,
        Err(ConnectionError::Forbidden)
    ));
    // Its creator deletes it.
    assert!(service.delete(&user("bob"), id).await.is_ok());
}

#[tokio::test]
async fn with_members_creating_only_an_owner_or_admin_confirms_what_it_may_do() {
    let repo = MemoryRepo::default();
    let service = members_service(&repo);
    let created = service
        .create(&user("bob"), lender(), Some(lender_login()))
        .await
        .unwrap();
    let id = created.connection.id;
    let access = ConnectionAccess {
        read_paths: lender().read_paths,
        operations: Vec::new(),
        token_host: None,
    };

    assert!(matches!(
        service
            .confirm_access(&user("bob"), id, access.clone())
            .await,
        Err(ConnectionError::Forbidden)
    ));
    let confirmed = service
        .confirm_access(&user("alice"), id, access)
        .await
        .unwrap();
    assert!(confirmed.access_confirmed);
    // An owner or admin still manages a member's connection.
    assert!(service.delete(&user("alice"), id).await.is_ok());
}

#[tokio::test]
async fn without_members_creating_a_member_still_cannot_get_or_test() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    let created = service
        .create(&user("alice"), lender(), Some(lender_login()))
        .await
        .unwrap();
    let id = created.connection.id;
    assert!(matches!(
        service.get(&user("bob"), id).await,
        Err(ConnectionError::Forbidden)
    ));
    assert!(matches!(
        service.test(&user("bob"), id).await,
        Err(ConnectionError::Forbidden)
    ));
    assert!(matches!(
        service
            .change_token_url(
                &user("bob"),
                id,
                "https://api.example.com/oauth/token2".to_owned()
            )
            .await,
        Err(ConnectionError::Forbidden)
    ));
}

#[tokio::test]
async fn an_owner_or_admin_can_stop_members_making_connections() {
    let repo = MemoryRepo::default();
    let service = members_service(&repo);
    assert_eq!(
        service.team_settings(&user("bob")).await.unwrap(),
        TeamConnectionSettings {
            members_can_be_allowed: true,
            members_may_create: true,
        }
    );
    let earlier = service.create(&user("bob"), lender(), None).await.unwrap();

    // A member cannot change it.
    assert!(matches!(
        service.set_members_may_create(&user("bob"), false).await,
        Err(ConnectionError::Forbidden)
    ));
    let off = service
        .set_members_may_create(&user("alice"), false)
        .await
        .unwrap();
    assert!(!off.members_may_create);
    assert!(
        !service
            .team_settings(&user("erin"))
            .await
            .unwrap()
            .members_may_create
    );

    // Members can no longer make one; owners and admins still can.
    assert!(matches!(
        service
            .create(
                &user("erin"),
                NewConnection {
                    name: "Other API".to_owned(),
                    ..lender()
                },
                None
            )
            .await,
        Err(ConnectionError::Forbidden)
    ));
    assert!(
        service
            .create(
                &user("alice"),
                NewConnection {
                    name: "Admin API".to_owned(),
                    ..lender()
                },
                None
            )
            .await
            .is_ok()
    );
    // What a member made before stays theirs to manage.
    assert!(
        service
            .delete(&user("bob"), earlier.connection.id)
            .await
            .is_ok()
    );

    // Turned back on, members make connections again.
    service
        .set_members_may_create(&user("alice"), true)
        .await
        .unwrap();
    assert!(
        service
            .create(
                &user("erin"),
                NewConnection {
                    name: "Other API".to_owned(),
                    ..lender()
                },
                None
            )
            .await
            .is_ok()
    );
    // The choice is the team's own: another team is unaffected.
    assert!(
        repo.member_creation
            .lock()
            .unwrap()
            .keys()
            .all(|team| *team == TEAM)
    );
}

#[tokio::test]
async fn without_members_creating_there_is_no_team_choice_to_make() {
    let repo = MemoryRepo::default();
    let service = service(&repo);
    // As before the setting existed: there is none to read or change.
    assert!(matches!(
        service.team_settings(&user("alice")).await,
        Err(ConnectionError::NotFound)
    ));
    assert!(matches!(
        service.set_members_may_create(&user("alice"), true).await,
        Err(ConnectionError::NotFound)
    ));
    assert!(repo.member_creation.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_member_cannot_make_one_once_the_team_stopped_it_even_mid_way() {
    // The team's choice is read again with the insert: a setting changed
    // after the first check still stops the connection.
    let repo = MemoryRepo::default();
    let service = members_service(&repo);
    repo.member_creation.lock().unwrap().insert(TEAM, false);
    assert!(matches!(
        repo.insert_within(
            &crate::test_support::stored(
                &(Arc::new(FakeSealer) as Arc<dyn crate::domain::ports::SecretSealer>),
                TEAM,
                &["api.example.com"],
                crate::test_support::settings(AuthKind::Bearer),
                None,
                false,
            ),
            MAX_TEAM_CONNECTIONS,
            true,
        )
        .await
        .unwrap(),
        InsertOutcome::MembersMayNot
    ));
    assert!(matches!(
        service.create(&user("bob"), lender(), None).await,
        Err(ConnectionError::Forbidden)
    ));
    assert!(repo.rows.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_team_limit_holds_for_members_too() {
    let repo = MemoryRepo::default();
    let service = members_service(&repo);
    for index in 0..MAX_TEAM_CONNECTIONS {
        service
            .create(
                &user("bob"),
                NewConnection {
                    name: format!("API {index}"),
                    ..lender()
                },
                None,
            )
            .await
            .unwrap();
    }
    assert!(matches!(
        service
            .create(
                &user("erin"),
                NewConnection {
                    name: "One too many".to_owned(),
                    ..lender()
                },
                None
            )
            .await,
        Err(ConnectionError::Invalid(text)) if text == TEAM_CONNECTIONS_REFUSAL
    ));
}
