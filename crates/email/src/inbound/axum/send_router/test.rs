use super::*;
use axum::response::IntoResponse;
use macro_authorization::CODE_EXECUTION_HEADER;

/// Only a person in their own session, or the platform for them, sends
/// (which credentials count is tested in
/// `macro_authorization::may_reach_outside`): whatever a program quotes, it
/// is refused.
#[test]
fn a_program_cannot_send_whatever_it_quotes() {
    let refusal = refuse_program_send(false).unwrap_err();
    assert_eq!(refusal.into_response().status(), StatusCode::FORBIDDEN);
    assert!(matches!(
        refuse_program_send(false),
        Err(SendMessageError::ConfirmationRequired)
    ));
    assert!(refuse_program_send(true).is_ok());
}
