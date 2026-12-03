use super::*;

#[test]
fn failures_map_to_codes() {
    assert_eq!(
        status_of(&DomainError::Taken),
        (StatusCode::CONFLICT, DomainErrorCode::Taken)
    );
    assert_eq!(
        status_of(&DomainError::Invalid),
        (StatusCode::BAD_REQUEST, DomainErrorCode::Invalid)
    );
    assert_eq!(
        status_of(&DomainError::NotConnected),
        (StatusCode::NOT_FOUND, DomainErrorCode::NotConnected)
    );
}
