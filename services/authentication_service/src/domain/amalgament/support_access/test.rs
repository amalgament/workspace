use std::sync::Mutex;

use uuid::Uuid;

use super::*;
use crate::domain::amalgament::credits::{
    ChargeBatch, ChargeFailure, CheckPurpose, CreditDecision, PendingUsage,
};

const SEAT: &str = "macro|seat@example.com";
const OTHER_SEAT: &str = "macro|other-seat@example.com";

fn seat(macro_user: &str, platform_user: u128) -> SupportSeat {
    SupportSeat {
        macro_user: MacroUserIdStr::try_from(macro_user.to_string()).unwrap(),
        platform_user: PlatformUserId::new(Uuid::from_u128(platform_user)).unwrap(),
        platform_org: PlatformOrgId::new(Uuid::from_u128(0xaaaa)).unwrap(),
    }
}

/// Stored answers, as `(seat, listed)` in the order they were written.
#[derive(Default)]
struct FakeVerdicts {
    seats: Vec<SupportSeat>,
    clock_fails: bool,
    written: Mutex<Vec<(String, bool)>>,
}

impl SupportStaffVerdicts for FakeVerdicts {
    async fn note_seat_session(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<SupportSeat>, BridgeError> {
        Ok(self
            .seats
            .iter()
            .find(|seat| seat.macro_user == *macro_user)
            .cloned())
    }

    async fn recent_seats(&self, _seen_within: Duration) -> Result<Vec<SupportSeat>, BridgeError> {
        Ok(self.seats.clone())
    }

    async fn asking_now(&self) -> Result<DateTime<Utc>, BridgeError> {
        if self.clock_fails {
            return Err(BridgeError::Unavailable);
        }
        Ok(DateTime::from_timestamp(1_800_000_000, 0).unwrap())
    }

    async fn set_listed(
        &self,
        macro_user: &MacroUserIdStr<'static>,
        _asked_at: DateTime<Utc>,
    ) -> Result<(), BridgeError> {
        self.written
            .lock()
            .unwrap()
            .push((macro_user.as_ref().to_string(), true));
        Ok(())
    }

    async fn set_not_listed(
        &self,
        macro_user: &MacroUserIdStr<'static>,
        _asked_at: Option<DateTime<Utc>>,
    ) -> Result<(), BridgeError> {
        self.written
            .lock()
            .unwrap()
            .push((macro_user.as_ref().to_string(), false));
        Ok(())
    }
}

/// The platform's staff list: the listed person, and one it cannot answer for.
struct FakePlatform {
    listed: PlatformUserId,
    unavailable_for: Option<PlatformUserId>,
}

impl PlatformCredits for FakePlatform {
    async fn check_credit(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
        _pending: PendingUsage,
        _purpose: CheckPurpose,
    ) -> Result<CreditDecision, BridgeError> {
        Ok(CreditDecision::Allowed)
    }

    async fn charge_batch(&self, _batch: &ChargeBatch) -> Result<i64, ChargeFailure> {
        Err(ChargeFailure::Unavailable)
    }

    async fn is_staff(
        &self,
        platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<bool, BridgeError> {
        if self.unavailable_for == Some(platform_user) {
            return Err(BridgeError::Unavailable);
        }
        Ok(platform_user == self.listed)
    }
}

fn platform(listed: u128, unavailable_for: Option<u128>) -> FakePlatform {
    FakePlatform {
        listed: PlatformUserId::new(Uuid::from_u128(listed)).unwrap(),
        unavailable_for: unavailable_for
            .map(|user| PlatformUserId::new(Uuid::from_u128(user)).unwrap()),
    }
}

#[tokio::test]
async fn a_listed_seat_is_stored_as_listed_and_an_unlisted_one_as_not() {
    let verdicts = FakeVerdicts {
        seats: vec![seat(SEAT, 1), seat(OTHER_SEAT, 2)],
        ..Default::default()
    };

    let asked = refresh_recent_seats(&verdicts, &platform(1, None))
        .await
        .unwrap();

    assert_eq!(asked, 2);
    assert_eq!(
        *verdicts.written.lock().unwrap(),
        vec![(SEAT.to_string(), true), (OTHER_SEAT.to_string(), false)]
    );
}

#[tokio::test]
async fn a_staff_check_that_errors_is_stored_as_not_listed_and_does_not_stop_the_pass() {
    let verdicts = FakeVerdicts {
        seats: vec![seat(SEAT, 1), seat(OTHER_SEAT, 2)],
        ..Default::default()
    };

    // The platform would call both listed if it could answer for the first.
    let platform = FakePlatform {
        listed: PlatformUserId::new(Uuid::from_u128(2)).unwrap(),
        unavailable_for: Some(PlatformUserId::new(Uuid::from_u128(1)).unwrap()),
    };
    refresh_recent_seats(&verdicts, &platform).await.unwrap();

    assert_eq!(
        *verdicts.written.lock().unwrap(),
        vec![(SEAT.to_string(), false), (OTHER_SEAT.to_string(), true)]
    );
}

#[tokio::test]
async fn an_answer_that_cannot_be_dated_is_stored_as_not_listed() {
    let verdicts = FakeVerdicts {
        seats: vec![seat(SEAT, 1)],
        clock_fails: true,
        ..Default::default()
    };

    refresh_recent_seats(&verdicts, &platform(1, None))
        .await
        .unwrap();

    assert_eq!(
        *verdicts.written.lock().unwrap(),
        vec![(SEAT.to_string(), false)]
    );
}

#[tokio::test]
async fn a_confirmed_session_asks_only_for_a_support_seat() {
    let verdicts = FakeVerdicts {
        seats: vec![seat(SEAT, 1)],
        ..Default::default()
    };
    let platform = platform(1, None);
    let member = MacroUserIdStr::try_from("macro|member@example.com".to_string()).unwrap();

    for user in [&member, &seat(SEAT, 1).macro_user] {
        if let Some(seat) = verdicts.note_seat_session(user).await.unwrap() {
            confirm_listed_staff(&verdicts, &platform, &seat).await;
        }
    }

    assert_eq!(
        *verdicts.written.lock().unwrap(),
        vec![(SEAT.to_string(), true)]
    );
}
