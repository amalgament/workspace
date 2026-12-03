use super::*;
use crate::domain::policy::PublishError;

#[test]
fn owner_failures_map_to_codes() {
    assert_eq!(
        owner_status(&PublishingError::Disabled),
        (StatusCode::NOT_FOUND, PublishingErrorCode::Disabled)
    );
    assert_eq!(
        owner_status(&PublishingError::Forbidden),
        (StatusCode::FORBIDDEN, PublishingErrorCode::Forbidden)
    );
    assert_eq!(
        owner_status(&PublishingError::Policy(PublishError::InsertColumns)),
        (StatusCode::BAD_REQUEST, PublishingErrorCode::Invalid)
    );
}
