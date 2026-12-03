use axum::http::{HeaderMap, HeaderValue};

use super::*;

/// Only a person in their own session changes do-not-contact: never an
/// agent, a code run, or an API, MCP, bot, harness or internal credential.
#[test]
fn only_a_person_changes_do_not_contact() {
    let none = HeaderMap::new();
    assert!(is_person(CredentialOrigin::Session, false, &none));
    assert!(!is_person(CredentialOrigin::Session, true, &none));
    let mut code = HeaderMap::new();
    code.insert(CODE_EXECUTION_HEADER, HeaderValue::from_static("1"));
    assert!(!is_person(CredentialOrigin::Session, false, &code));
    for origin in [
        CredentialOrigin::MacroApiJwt,
        CredentialOrigin::UserApiKey,
        CredentialOrigin::Bot,
        CredentialOrigin::Harness,
        CredentialOrigin::Internal,
    ] {
        assert!(!is_person(origin.clone(), false, &none), "{origin:?}");
    }
}
