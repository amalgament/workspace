use super::*;

/// The teams service's seat refusal reaches the caller as a 403 with its own
/// wording; any other failure of the check refuses as an internal error.
#[test]
fn a_seat_is_forbidden_and_a_failed_check_is_internal() {
    assert!(matches!(
        seat_refusal(TeamError::StaffSupportSeat),
        TeamAgentError::Forbidden(SUPPORT_SEAT_REFUSAL)
    ));
    assert!(matches!(
        seat_refusal(TeamError::TeamDoesNotExist),
        TeamAgentError::Internal(_)
    ));
}
