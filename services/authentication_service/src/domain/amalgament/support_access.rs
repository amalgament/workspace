//! Keeps the platform's word on which support seats belong to listed staff.
//!
//! The support full access rule (migration `20261116192526`) gives a support
//! seat everything its team owns only while `amalgament_support_staff_verdict`
//! holds an answer under five minutes old saying the seat's person is listed
//! staff. This module is the only writer of that answer. It asks the platform
//! when a seat's session is confirmed, and again every
//! [`SUPPORT_STAFF_REFRESH_INTERVAL`] for seats seen recently. Anything but a
//! plain "listed" clears the answer, so an error closes the rule at once and
//! a refresh that stops running closes it within five minutes. Answers carry
//! the time the platform was asked: a "listed" asked for before the stored
//! answer is dropped, and "not listed" always wins.

#[cfg(test)]
mod test;

use std::{future::Future, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};

use macro_auth::amalgament::{PlatformOrgId, PlatformUserId};
use macro_user_id::user_id::MacroUserIdStr;
use tracing::Instrument;

use super::{BridgeError, TeamBridge, credits::PlatformCredits};

/// How often recently seen seats are asked about again. Under half the five
/// minutes the rule trusts an answer for, so one missed pass does not close
/// a seat that is still listed.
pub const SUPPORT_STAFF_REFRESH_INTERVAL: Duration = Duration::from_secs(120);

/// How long after its last confirmed session a seat keeps being asked about.
/// It only bounds the calls to the platform: a seat that is not signed in
/// reaches nothing whatever its answer says.
pub const SUPPORT_SEAT_RECENT_WINDOW: Duration = Duration::from_secs(12 * 60 * 60);

/// A support seat and the staff person and organization it stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportSeat {
    pub macro_user: MacroUserIdStr<'static>,
    pub platform_user: PlatformUserId,
    pub platform_org: PlatformOrgId,
}

/// The stored answers, one per support seat.
#[allow(async_fn_in_trait)] // Internal port; implementations are owned by this service.
pub trait SupportStaffVerdicts: Send + Sync {
    /// Note that `macro_user`'s session was just confirmed. The seat when
    /// that user is a support seat, `None` for everyone else.
    async fn note_seat_session(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<SupportSeat>, BridgeError>;

    /// Seats whose session was confirmed within `seen_within`.
    async fn recent_seats(&self, seen_within: Duration) -> Result<Vec<SupportSeat>, BridgeError>;

    /// The time to stamp on a question about to be put to the platform, on
    /// the clock the rule reads answers by.
    async fn asking_now(&self) -> Result<DateTime<Utc>, BridgeError>;

    /// Store "listed staff", asked at `asked_at`. Dropped when the stored
    /// answer was asked for at the same time or later.
    async fn set_listed(
        &self,
        macro_user: &MacroUserIdStr<'static>,
        asked_at: DateTime<Utc>,
    ) -> Result<(), BridgeError>;

    /// Clear the answer. Always applied, whatever is stored, and a "listed"
    /// asked for before `asked_at` can no longer be written over it.
    async fn set_not_listed(
        &self,
        macro_user: &MacroUserIdStr<'static>,
        asked_at: Option<DateTime<Utc>>,
    ) -> Result<(), BridgeError>;
}

/// Ask the platform about one seat and store the answer. A platform error is
/// stored as "not listed": the rule must never run on an answer nobody gave.
pub async fn confirm_listed_staff<S: SupportStaffVerdicts, C: PlatformCredits>(
    verdicts: &S,
    platform: &C,
    seat: &SupportSeat,
) {
    // Stamped before asking, so an answer is never dated later than the
    // question it answers.
    let asked_at = verdicts
        .asking_now()
        .await
        .inspect_err(|error| tracing::warn!(error = ?error, "support staff ask time unavailable"))
        .ok();
    let listed = match (
        asked_at,
        platform
            .is_staff(seat.platform_user, seat.platform_org)
            .await,
    ) {
        (Some(asked_at), Ok(true)) => Some(asked_at),
        (_, Ok(_)) => None,
        (_, Err(error)) => {
            tracing::warn!(error = ?error, "support staff check unavailable; closing support full access");
            None
        }
    };
    let stored = match listed {
        Some(asked_at) => verdicts.set_listed(&seat.macro_user, asked_at).await,
        None => verdicts.set_not_listed(&seat.macro_user, asked_at).await,
    };
    if let Err(error) = stored {
        // The stored answer lapses on its own after five minutes.
        tracing::warn!(error = ?error, listed = listed.is_some(), "support staff answer could not be stored");
    }
}

/// Ask the platform about every recently seen seat. One seat's failure never
/// stops the others. Returns how many seats were asked about.
pub async fn refresh_recent_seats<S: SupportStaffVerdicts, C: PlatformCredits>(
    verdicts: &S,
    platform: &C,
) -> Result<usize, BridgeError> {
    let seats = verdicts.recent_seats(SUPPORT_SEAT_RECENT_WINDOW).await?;
    for seat in &seats {
        confirm_listed_staff(verdicts, platform, seat).await;
    }
    Ok(seats.len())
}

impl<V: PlatformCredits, R: SupportStaffVerdicts> TeamBridge<V, R> {
    /// Called once a session has been confirmed as current. For a support
    /// seat, asks the platform whether its person is listed staff and stores
    /// the answer, so access is right from the first request. Never fails the
    /// session: a seat without an answer simply has no extra access.
    pub async fn support_session_confirmed(&self, macro_user: &MacroUserIdStr<'static>) {
        match self.links.note_seat_session(macro_user).await {
            Ok(Some(seat)) => confirm_listed_staff(&self.links, &self.verifier, &seat).await,
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(error = ?error, "support seat session could not be noted");
            }
        }
    }

    /// One refresh pass over recently seen seats.
    pub async fn refresh_support_staff(&self) -> Result<usize, BridgeError> {
        refresh_recent_seats(&self.links, &self.verifier).await
    }
}

/// Refresh every `interval` until `shutdown` resolves. Replicas may all run
/// it: each pass only overwrites an answer with a newer one.
pub async fn run_support_staff_refresh<V, R>(
    bridge: Arc<TeamBridge<V, R>>,
    interval: Duration,
    shutdown: impl Future<Output = ()> + Send,
) where
    V: PlatformCredits,
    R: SupportStaffVerdicts,
{
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            () = &mut shutdown => return,
            () = tokio::time::sleep(interval) => {}
        }
        let pass = bridge
            .refresh_support_staff()
            .instrument(tracing::info_span!("amalgament.refresh_support_staff"))
            .await;
        match pass {
            Ok(seats) => tracing::debug!(seats, "support staff refresh pass finished"),
            Err(error) => tracing::warn!(error = ?error, "support staff refresh pass failed"),
        }
    }
}
