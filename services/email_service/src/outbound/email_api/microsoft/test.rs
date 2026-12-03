use super::token_error;
use authentication_service_client::error::{AuthServiceClientError, GenericErrorResponse};
use email_api_client::domain::models::TokenError;

#[test]
fn a_transient_failure_keeps_its_cause() {
    let error = token_error(AuthServiceClientError::Generic(GenericErrorResponse {
        message: "authentication service unreachable: error sending request: dns error".into(),
    }));
    let TokenError::Transient { message } = error else {
        panic!("expected a transient error");
    };
    assert_eq!(
        message,
        "Microsoft authorization is temporarily unavailable: \
         authentication service unreachable: error sending request: dns error"
    );
}

#[test]
fn a_missing_route_is_transient_and_named() {
    let TokenError::Transient { message } = token_error(AuthServiceClientError::NotFound) else {
        panic!("expected a transient error");
    };
    assert_eq!(
        message,
        "Microsoft authorization is temporarily unavailable: not found"
    );
}

#[test]
fn refusals_ask_for_reconnecting() {
    assert!(matches!(
        token_error(AuthServiceClientError::Unauthorized),
        TokenError::ReauthRequired
    ));
    assert!(matches!(
        token_error(AuthServiceClientError::Forbidden),
        TokenError::ReauthRequired
    ));
}
