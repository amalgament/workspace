//! The stored staff answers behind the support full access rule
//! (`amalgament_support_staff_verdict`).

#[cfg(test)]
mod test;

use std::time::Duration;

use chrono::{DateTime, Utc};

use macro_auth::amalgament::{PlatformOrgId, PlatformUserId};
use macro_user_id::{cowlike::CowLike, user_id::MacroUserIdStr};
use uuid::Uuid;

use super::PgTeamMemberLinks;
use crate::domain::amalgament::{
    BridgeError,
    support_access::{SupportSeat, SupportStaffVerdicts},
};

fn seat(macro_user: &str, platform_user: Uuid, platform_org: Uuid) -> Option<SupportSeat> {
    Some(SupportSeat {
        macro_user: MacroUserIdStr::parse_from_str(macro_user)
            .ok()?
            .into_owned(),
        platform_user: PlatformUserId::new(platform_user)?,
        platform_org: PlatformOrgId::new(platform_org)?,
    })
}

impl SupportStaffVerdicts for PgTeamMemberLinks {
    async fn note_seat_session(
        &self,
        macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<SupportSeat>, BridgeError> {
        // Keeps any stored answer: only the platform's word changes it.
        let row = sqlx::query!(
            r#"
            WITH noted AS (
                INSERT INTO amalgament_support_staff_verdict (macro_user_id, session_seen_at)
                SELECT seat.macro_user_id, NOW()
                FROM amalgament_staff_seat seat
                WHERE lower(seat.macro_user_id) = lower($1)
                ON CONFLICT (macro_user_id) DO UPDATE SET session_seen_at = NOW()
                RETURNING macro_user_id
            )
            SELECT seat.macro_user_id, seat.platform_user_id, seat.platform_org_id
            FROM noted
            JOIN amalgament_staff_seat seat ON seat.macro_user_id = noted.macro_user_id
            "#,
            macro_user.as_ref(),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        match row {
            None => Ok(None),
            Some(row) => seat(
                &row.macro_user_id,
                row.platform_user_id,
                row.platform_org_id,
            )
            .map(Some)
            .ok_or(BridgeError::Unavailable),
        }
    }

    async fn recent_seats(&self, seen_within: Duration) -> Result<Vec<SupportSeat>, BridgeError> {
        let rows = sqlx::query!(
            r#"
            SELECT seat.macro_user_id, seat.platform_user_id, seat.platform_org_id
            FROM amalgament_support_staff_verdict verdict
            JOIN amalgament_staff_seat seat ON seat.macro_user_id = verdict.macro_user_id
            WHERE verdict.session_seen_at > NOW() - make_interval(secs => $1)
            ORDER BY seat.macro_user_id
            "#,
            seen_within.as_secs_f64(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        // A row that does not parse is skipped, so one bad seat never stops
        // the others from being asked about; its answer lapses on its own.
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                seat(
                    &row.macro_user_id,
                    row.platform_user_id,
                    row.platform_org_id,
                )
            })
            .collect())
    }

    async fn asking_now(&self) -> Result<DateTime<Utc>, BridgeError> {
        sqlx::query_scalar!(r#"SELECT NOW() AS "now!""#)
            .fetch_one(&self.pool)
            .await
            .map_err(|_| BridgeError::Unavailable)
    }

    async fn set_listed(
        &self,
        macro_user: &MacroUserIdStr<'static>,
        asked_at: DateTime<Utc>,
    ) -> Result<(), BridgeError> {
        sqlx::query!(
            r#"
            UPDATE amalgament_support_staff_verdict
            SET staff_confirmed_at = $2, asked_at = $2
            WHERE lower(macro_user_id) = lower($1)
              AND (asked_at IS NULL OR asked_at < $2)
            "#,
            macro_user.as_ref(),
            asked_at,
        )
        .execute(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(())
    }

    async fn set_not_listed(
        &self,
        macro_user: &MacroUserIdStr<'static>,
        asked_at: Option<DateTime<Utc>>,
    ) -> Result<(), BridgeError> {
        sqlx::query!(
            r#"
            UPDATE amalgament_support_staff_verdict
            SET staff_confirmed_at = NULL,
                asked_at = GREATEST(asked_at, COALESCE($2, NOW()))
            WHERE lower(macro_user_id) = lower($1)
            "#,
            macro_user.as_ref(),
            asked_at,
        )
        .execute(&self.pool)
        .await
        .map_err(|_| BridgeError::Unavailable)?;
        Ok(())
    }
}
