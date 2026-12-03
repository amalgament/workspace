//! The owner routes with the real authorization extractor: a session
//! creates, lists and replaces logins; an API token never does; no answer
//! carries a secret.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, header};
use macro_authorization::{
    InternalAuthConfig, JwtValidator, MacroAuthorizationError, MacroAuthorizationServiceImpl,
    NoBotAuthorizer, NoUserApiKeyAuthorizer, ValidatedIdentity,
};
use rootcause::Report;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;
use crate::domain::service::ConnectionServiceImpl;
use crate::test_support::{FakeSealer, MemoryRepo, Roles};

/// `alice` and `bob` are sessions; `alice-api` is Alice's API token.
#[derive(Clone, Copy)]
struct Tokens;

impl JwtValidator for Tokens {
    fn validate_credential(
        &self,
        jwt: &str,
    ) -> Result<macro_authorization::ValidatedCredential, Report<MacroAuthorizationError>> {
        let (name, origin) = match jwt {
            "alice" | "bob" => (jwt, CredentialOrigin::Session),
            "alice-api" => ("alice", CredentialOrigin::MacroApiJwt),
            _ => return Err(Report::new(MacroAuthorizationError::InvalidCredentials)),
        };
        Ok(macro_authorization::ValidatedCredential {
            origin,
            identity: ValidatedIdentity {
                agent_id: None,
                user_id: format!("macro|{name}@test.com"),
                fusion_user_id: format!("fusion-{name}"),
                organization_id: None,
                permissions: None,
                agent_via: None,
                routine_id: None,
                routine_run_id: None,
            },
        })
    }
}

fn app() -> axum::Router {
    let service = Arc::new(ConnectionServiceImpl::new(
        MemoryRepo::default(),
        Roles,
        Arc::new(FakeSealer),
    ));
    let authorization = MacroAuthorizationState::new(Arc::new(MacroAuthorizationServiceImpl::new(
        Tokens,
        InternalAuthConfig {
            api_key: "custom-connections-internal-key".to_string(),
            default_user_id: None,
        },
        NoBotAuthorizer,
        NoUserApiKeyAuthorizer,
    )));
    Router::new().nest(
        "/custom-connections",
        custom_connections_router(CustomConnectionsRouterState::new(service, authorization)),
    )
}

async fn call(
    app: &axum::Router,
    method: Method,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, String) {
    let builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    let request = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

fn create_body() -> Value {
    json!({
        "name": "Lender API",
        "hosts": ["api.example.com"],
        "auth": {"kind": "bearer"},
        "secrets": {"token": "tok-SECRET-route"},
    })
}

#[tokio::test]
async fn a_session_owner_manages_connections_and_never_reads_a_login_back() {
    let app = app();

    let (status, created) = call(
        &app,
        Method::POST,
        "/custom-connections",
        "alice",
        Some(create_body()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = serde_json::from_str::<Value>(&created).unwrap()["connection"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, listed) = call(&app, Method::GET, "/custom-connections", "alice", None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, replaced) = call(
        &app,
        Method::PUT,
        &format!("/custom-connections/{id}/secrets"),
        "alice",
        Some(json!({"secrets": {"token": "tok-SECRET-new"}, "signInHost": "api.example.com"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replaced}");

    for answer in [&created, &listed, &replaced] {
        assert!(!answer.contains("tok-SECRET"), "{answer}");
    }
    assert!(listed.contains("\"hasSecret\":true"));
    let (status, _) = call(
        &app,
        Method::DELETE,
        &format!("/custom-connections/{id}"),
        "alice",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn an_api_token_or_a_member_is_refused() {
    let app = app();
    let (status, _) = call(
        &app,
        Method::POST,
        "/custom-connections",
        "alice-api",
        Some(create_body()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(&app, Method::GET, "/custom-connections", "alice-api", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(
        &app,
        Method::POST,
        "/custom-connections",
        "bob",
        Some(create_body()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_page_confirms_the_sign_in_host_and_moving_it_asks_again() {
    let app = app();
    let (status, created) = call(
        &app,
        Method::POST,
        "/custom-connections",
        "alice",
        Some(json!({
            "name": "Split sign-in",
            "hosts": ["api.example.com"],
            "auth": {"kind": "oauth_password", "tokenUrl": "https://sso.example.com/adfs/oauth2/token"},
            "readPaths": [{"path": "/v1/loans", "description": "List the loans"}],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let created: Value = serde_json::from_str(&created).unwrap();
    assert_eq!(created["connection"]["tokenHost"], "sso.example.com");
    let id = created["connection"]["id"].as_str().unwrap().to_owned();
    let access = |token_host: Value| {
        json!({
            "readPaths": [{"path": "/v1/loans", "description": "List the loans"}],
            "tokenHost": token_host,
        })
    };

    let (status, _) = call(
        &app,
        Method::PUT,
        &format!("/custom-connections/{id}/access"),
        "alice",
        Some(access(Value::Null)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, confirmed) = call(
        &app,
        Method::PUT,
        &format!("/custom-connections/{id}/access"),
        "alice",
        Some(access(json!("sso.example.com"))),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{confirmed}");
    assert!(confirmed.contains("\"accessConfirmed\":true"));

    // Only a session owner moves the sign-in, and moving it asks again.
    let (status, _) = call(
        &app,
        Method::PUT,
        &format!("/custom-connections/{id}/sign-in"),
        "alice-api",
        Some(json!({"tokenUrl": "https://login.example.com/token"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, moved) = call(
        &app,
        Method::PUT,
        &format!("/custom-connections/{id}/sign-in"),
        "alice",
        Some(json!({"tokenUrl": "https://login.example.com/token"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert!(moved.contains("\"accessConfirmed\":false"));
    assert!(moved.contains("\"tokenHost\":\"login.example.com\""));
    assert!(moved.contains("\"hasSecret\":false"));

    // The login is typed again on a page that shows the new host. A page
    // that names no sign-in host (an older page) is refused outright.
    let secrets = json!({"username": "u", "password": "pw-SECRET-route", "clientId": "c"});
    let put_login = |body: Value| {
        let app = app.clone();
        let path = format!("/custom-connections/{id}/secrets");
        async move { call(&app, Method::PUT, &path, "alice", Some(body)).await }
    };
    for stale in [
        json!({"secrets": secrets}),
        json!({"secrets": secrets, "signInHost": null}),
        json!({"secrets": secrets, "tokenHost": "login.example.com"}),
        json!({"secrets": secrets, "signInHost": "sso.example.com"}),
        json!({"secrets": secrets, "signInHost": ""}),
    ] {
        let (status, refused) = put_login(stale.clone()).await;
        assert!(status.is_client_error(), "{stale}: {status} {refused}");
    }
    let (status, saved) =
        put_login(json!({"secrets": secrets, "signInHost": "login.example.com"})).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert!(saved.contains("\"hasSecret\":true"));
    assert!(!saved.contains("pw-SECRET-route"));

    // Moved onto the API host: the login is cleared again, an omitted or
    // stale sign-in host is refused, and only the API host is taken.
    let (status, on_api) = call(
        &app,
        Method::PUT,
        &format!("/custom-connections/{id}/sign-in"),
        "alice",
        Some(json!({"tokenUrl": "https://api.example.com/token"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{on_api}");
    assert!(on_api.contains("\"tokenHost\":null"), "{on_api}");
    assert!(on_api.contains("\"hasSecret\":false"));
    for stale in [
        json!({"secrets": secrets}),
        json!({"secrets": secrets, "signInHost": null}),
        json!({"secrets": secrets, "signInHost": "login.example.com"}),
    ] {
        let (status, refused) = put_login(stale.clone()).await;
        assert!(status.is_client_error(), "{stale}: {status} {refused}");
    }
    let (status, saved) =
        put_login(json!({"secrets": secrets, "signInHost": "api.example.com"})).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert!(saved.contains("\"hasSecret\":true"));
}
