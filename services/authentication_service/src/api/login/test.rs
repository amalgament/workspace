use super::password_sign_in;
use crate::service::signup_policy::SignupPolicy;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use tower::ServiceExt;

/// Stands in for the password sign-in route: reaching it would check a
/// password against any account.
fn password_stand_in() -> axum::Router {
    axum::Router::new().route(
        "/password",
        axum::routing::post(|| async { StatusCode::OK }),
    )
}

async fn post_password(policy: &SignupPolicy, account_site: bool) -> StatusCode {
    password_sign_in(policy, account_site, password_stand_in)
        .oneshot(
            Request::builder()
                .uri("/password")
                .method("POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

/// Where the account site signs people in, password sign-in does not exist:
/// with the bridge configured, or where accounts come only from it.
#[tokio::test]
async fn password_sign_in_is_not_mounted_where_the_account_site_signs_people_in() {
    assert_eq!(
        post_password(&SignupPolicy::allow_all(), true).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post_password(&SignupPolicy::bridge_only(), false).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post_password(&SignupPolicy::bridge_only(), true).await,
        StatusCode::NOT_FOUND
    );
}

/// Upstream's behaviour: with no account site, it is mounted.
#[tokio::test]
async fn password_sign_in_is_mounted_without_an_account_site() {
    assert_eq!(
        post_password(&SignupPolicy::allow_all(), false).await,
        StatusCode::OK
    );
}

/// The guard nested at `/login`, under both mounts the service serves (root
/// and `/auth`), as `api_router` nests the login router.
async fn post_mounted(policy: &SignupPolicy, account_site: bool, uri: &str) -> StatusCode {
    let login = password_sign_in(policy, account_site, password_stand_in);
    crate::api::mount_at_root_and_prefix(axum::Router::new().nest("/login", login))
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

#[tokio::test]
async fn password_sign_in_answers_not_found_at_every_mount_where_the_account_site_signs_people_in() {
    for uri in ["/login/password", "/auth/login/password"] {
        for (policy, account_site) in [
            (SignupPolicy::allow_all(), true),
            (SignupPolicy::bridge_only(), false),
        ] {
            assert_eq!(
                post_mounted(&policy, account_site, uri).await,
                StatusCode::NOT_FOUND,
                "{uri}"
            );
        }
        assert_eq!(
            post_mounted(&SignupPolicy::allow_all(), false, uri).await,
            StatusCode::OK,
            "{uri}"
        );
    }
}

/// The text between `open` (an opening parenthesis) and its matching close.
fn inside_parens(source: &str, open: usize) -> &str {
    let mut depth = 0usize;
    for (offset, c) in source[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return &source[open + 1..open + offset];
                }
            }
            _ => {}
        }
    }
    panic!("unbalanced parentheses");
}

/// Every Rust source file of this service, with its path.
fn service_sources() -> Vec<(String, String)> {
    fn walk(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                out.push((path.display().to_string(), text));
            }
        }
    }
    let mut out = Vec::new();
    walk(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut out,
    );
    out
}

/// The password route and its handler are built only inside the guard's own
/// arguments, and nothing else in the service mounts the handler or signs in
/// with a password: a route added beside the guard, after an empty guard
/// call, or in another router fails here.
#[test]
fn password_sign_in_is_mounted_only_inside_the_guard() {
    let login = include_str!("../login.rs");
    let call = login
        .find("password_sign_in(\n")
        .expect("the login router calls the guard");
    let arguments = inside_parens(login, call + "password_sign_in".len());
    assert!(arguments.contains("\"/password\""), "the route is in the guard's arguments");
    assert!(arguments.contains("password::handler"), "the handler is in the guard's arguments");
    assert!(arguments.contains("state.amalgament_bridge.is_some()"));
    assert!(arguments.contains("state.signup_policy"));
    assert_eq!(login.matches("\"/password\"").count(), 1, "one /password route");
    assert_eq!(login.matches("password::handler").count(), 1, "one use of the handler");

    let this_file = file!().replace('\\', "/");
    for (path, text) in service_sources() {
        let path = path.replace('\\', "/");
        if path.ends_with(&this_file) {
            continue;
        }
        if text.contains("password::handler") {
            assert!(
                path.ends_with("src/api/login.rs") || path.ends_with("src/api/swagger.rs"),
                "{path} uses the password handler"
            );
        }
        if text.contains(".password_login(") {
            assert!(
                path.ends_with("src/api/login/password.rs"),
                "{path} signs in with a password"
            );
        }
    }
}
