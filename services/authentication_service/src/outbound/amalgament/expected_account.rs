//! Accounts the identity bridge announced before creating them. In
//! production the create-user webhook admits a new FusionAuth user only when
//! [`claim`] finds its announcement, so the bridge is the only way in.

#[cfg(test)]
mod test;

use sqlx::PgPool;
use uuid::Uuid;

/// How long an announcement stays claimable, in seconds.
pub const EXPECTED_FOR_SECONDS: i64 = 15 * 60;

/// Announce that the bridge is about to create `fusionauth_user_id` for
/// `email`. Committed on its own, before FusionAuth is called, so the
/// webhook (on another connection) sees it. Also drops stale announcements.
pub async fn announce(
    pool: &PgPool,
    fusionauth_user_id: Uuid,
    email: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "DELETE FROM amalgament_expected_account
         WHERE expected_at < now() - make_interval(secs => $1)",
        EXPECTED_FOR_SECONDS as f64,
    )
    .execute(pool)
    .await?;
    sqlx::query!(
        "INSERT INTO amalgament_expected_account (fusionauth_user_id, email, expected_at)
         VALUES ($1, lower($2), now())
         ON CONFLICT (fusionauth_user_id)
         DO UPDATE SET email = EXCLUDED.email, expected_at = EXCLUDED.expected_at",
        fusionauth_user_id,
        email,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Whether the bridge announced `fusionauth_user_id` with `email` within the
/// window; a match is consumed, so it admits one account once.
pub async fn claim(
    pool: &PgPool,
    fusionauth_user_id: Uuid,
    email: &str,
) -> Result<bool, sqlx::Error> {
    let claimed = sqlx::query_scalar!(
        "DELETE FROM amalgament_expected_account
         WHERE fusionauth_user_id = $1 AND email = lower($2)
           AND expected_at >= now() - make_interval(secs => $3)
         RETURNING fusionauth_user_id",
        fusionauth_user_id,
        email,
        EXPECTED_FOR_SECONDS as f64,
    )
    .fetch_optional(pool)
    .await?;
    Ok(claimed.is_some())
}
