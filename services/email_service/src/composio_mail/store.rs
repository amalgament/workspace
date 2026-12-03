//! `email_link_composio_accounts` and `email_link_sync_policy`.

use super::{
    DAILY_MANUAL_REFRESHES, DEFAULT_INTERVAL_SECS, FREE_INTERVAL_SECS, REFRESH_THROTTLE_SECS,
    Toolkit, cadence, poll,
};
use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};
use std::time::Duration;
use uuid::Uuid;

/// One Composio connected account backing a link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkAccount {
    /// The toolkit slug (`gmail`, `googlecalendar`, `outlook`).
    pub toolkit: String,
    /// Composio's connected-account id.
    pub connected_account_id: String,
    /// The id Composio knows the connecting user by.
    pub composio_user_id: String,
}

/// The Composio accounts backing `link_id`; empty for any other link.
pub async fn accounts_for_link(db: &PgPool, link_id: Uuid) -> sqlx::Result<Vec<LinkAccount>> {
    sqlx::query_as!(
        LinkAccount,
        r#"SELECT toolkit, connected_account_id, composio_user_id
        FROM email_link_composio_accounts WHERE link_id = $1 ORDER BY toolkit"#,
        link_id,
    )
    .fetch_all(db)
    .await
}

/// Whether `connected_account_id` is one of a user's AI app connections
/// (`pipedream_mcp_connections`), which the agent can reach.
#[expect(
    clippy::disallowed_methods,
    reason = "runtime query: the statement is not in the offline cache yet"
)]
pub async fn is_app_connection(db: &PgPool, connected_account_id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM pipedream_mcp_connections WHERE account_id = $1)",
    )
    .bind(connected_account_id)
    .fetch_one(db)
    .await
}

/// Whether `link_id` connects through Composio.
pub async fn is_composio_link(db: &PgPool, link_id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM email_link_composio_accounts WHERE link_id = $1) AS "exists!""#,
        link_id,
    )
    .fetch_one(db)
    .await
}

/// Point `link_id`'s `toolkit` at `connected_account_id`, active. Returns
/// the account it replaced, if a different one was stored, so the caller can
/// delete it at Composio after committing.
pub async fn upsert_account(
    conn: &mut PgConnection,
    link_id: Uuid,
    toolkit: Toolkit,
    connected_account_id: &str,
    composio_user_id: &str,
) -> sqlx::Result<Option<String>> {
    let previous = sqlx::query_scalar!(
        r#"SELECT connected_account_id FROM email_link_composio_accounts
        WHERE link_id = $1 AND toolkit = $2 FOR UPDATE"#,
        link_id,
        toolkit.slug(),
    )
    .fetch_optional(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO email_link_composio_accounts
            (link_id, toolkit, connected_account_id, composio_user_id, status)
        VALUES ($1, $2, $3, $4, 'active')
        ON CONFLICT (link_id, toolkit) DO UPDATE SET
            connected_account_id = EXCLUDED.connected_account_id,
            composio_user_id = EXCLUDED.composio_user_id,
            status = 'active'"#,
        link_id,
        toolkit.slug(),
        connected_account_id,
        composio_user_id,
    )
    .execute(&mut *conn)
    .await?;
    // A failed delete of this account may still be queued from an earlier
    // replacement. The account now backs a live link again.
    sqlx::query!(
        "DELETE FROM composio_account_deletions WHERE connected_account_id = $1",
        connected_account_id,
    )
    .execute(&mut *conn)
    .await?;
    Ok(previous.filter(|previous| previous != connected_account_id))
}

/// Create the link's sync policy, or, on a reconnect, unpause it and make it
/// due now. The interval is kept.
pub async fn activate_policy(conn: &mut PgConnection, link_id: Uuid) -> sqlx::Result<()> {
    sqlx::query!(
        r#"INSERT INTO email_link_sync_policy (link_id) VALUES ($1)
        ON CONFLICT (link_id) DO UPDATE SET
            next_poll_at = now(), consecutive_failures = 0, paused_reason = NULL"#,
        link_id,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Claim up to `limit` Gmail links whose poll is due, holding each for
/// `lease` so a lost queue message is retried once it passes. Rows another
/// worker holds are skipped.
pub async fn claim_due_gmail_polls(
    db: &PgPool,
    limit: i64,
    lease: Duration,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar!(
        r#"WITH due AS (
            SELECT p.link_id FROM email_link_sync_policy p
            JOIN email_links l ON l.id = p.link_id
            JOIN email_link_composio_accounts a ON a.link_id = p.link_id AND a.toolkit = 'gmail'
            WHERE p.paused_reason IS NULL AND p.next_poll_at <= now()
              AND l.provider = 'GMAIL' AND l.is_sync_active AND NOT l.needs_reauth
              AND l.disconnect_requested_at IS NULL AND l.deleting_at IS NULL
            ORDER BY p.next_poll_at
            LIMIT $1
            FOR UPDATE OF p SKIP LOCKED
        )
        UPDATE email_link_sync_policy p SET next_poll_at = now() + make_interval(secs => $2)
        FROM due WHERE p.link_id = due.link_id
        RETURNING p.link_id"#,
        limit,
        lease.as_secs_f64(),
    )
    .fetch_all(db)
    .await
}

/// Make a claimed poll due again, after its queue message failed to send.
pub async fn release_gmail_poll(db: &PgPool, link_id: Uuid) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE email_link_sync_policy SET next_poll_at = now() WHERE link_id = $1",
        link_id,
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Record a finished poll: the next one is one interval away.
pub async fn record_poll_success(db: &PgPool, link_id: Uuid) -> sqlx::Result<()> {
    sqlx::query!(
        r#"UPDATE email_link_sync_policy SET
            next_poll_at = now() + make_interval(secs => COALESCE(interval_seconds, $2)),
            consecutive_failures = 0, last_success_at = now()
        WHERE link_id = $1"#,
        link_id,
        DEFAULT_INTERVAL_SECS as f64,
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Record a failed poll and schedule the next one by [`poll::failure_delay`].
pub async fn record_poll_failure(
    db: &PgPool,
    link_id: Uuid,
    retry_after: Option<Duration>,
) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    let Some(row) = sqlx::query!(
        r#"SELECT COALESCE(interval_seconds, $2) AS "interval!", consecutive_failures
        FROM email_link_sync_policy WHERE link_id = $1 FOR UPDATE"#,
        link_id,
        DEFAULT_INTERVAL_SECS as i32,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(());
    };
    let failures = row.consecutive_failures.saturating_add(1);
    let delay = poll::failure_delay(i64::from(row.interval), failures, retry_after);
    sqlx::query!(
        r#"UPDATE email_link_sync_policy SET consecutive_failures = $2,
            next_poll_at = now() + make_interval(secs => $3)
        WHERE link_id = $1"#,
        link_id,
        failures,
        delay as f64,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Stop polling until the user reconnects: the Composio account no longer
/// authorizes calls.
pub async fn pause_for_reauth(db: &PgPool, link_id: Uuid) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query!(
        "UPDATE email_link_sync_policy SET paused_reason = 'needs_reauth' WHERE link_id = $1",
        link_id,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE email_link_composio_accounts SET status = 'needs_reauth' WHERE link_id = $1",
        link_id,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// What "Refresh now" did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshOutcome {
    /// Every sync loop of the link is due now.
    Refreshed,
    /// The link refreshed less than [`REFRESH_THROTTLE_SECS`] ago.
    Throttled,
    /// The link is on the daily cadence and has used its
    /// [`DAILY_MANUAL_REFRESHES`] for this UTC day.
    DailyLimit,
    /// The link has no sync policy: it is not a Composio link.
    NotComposio,
}

/// How often a refresh refused at the daily limit may put the link's
/// cadence check first in line.
pub const LIMITED_RECHECK_SECS: f64 = 300.0;

/// Make every sync loop of `link_id` due now, at most once per
/// [`REFRESH_THROTTLE_SECS`], and for a link on the daily cadence at most
/// [`DAILY_MANUAL_REFRESHES`] times per UTC day: the Gmail poll
/// (`next_poll_at`), Outlook mail streams, Outlook calendar work, and Google
/// Calendar (which reads `last_manual_at`). A link last checked for its
/// cadence over [`cadence::RECHECK`] ago is checked first on the next pass;
/// refreshing never asks the platform more often than that. The caller has
/// checked ownership.
pub async fn request_refresh(db: &PgPool, link_id: Uuid) -> sqlx::Result<RefreshOutcome> {
    let mut tx = db.begin().await?;
    let state = sqlx::query!(
        r#"SELECT (last_manual_at IS NOT NULL
                AND last_manual_at > now() - make_interval(secs => $2)) AS "throttled!",
            (COALESCE(interval_seconds, $3) >= $4
                AND manual_refresh_day IS NOT DISTINCT FROM (now() AT TIME ZONE 'utc')::date
                AND manual_refreshes >= $5) AS "daily_limit!"
        FROM email_link_sync_policy WHERE link_id = $1 FOR UPDATE"#,
        link_id,
        REFRESH_THROTTLE_SECS as f64,
        DEFAULT_INTERVAL_SECS as i32,
        FREE_INTERVAL_SECS as i32,
        DAILY_MANUAL_REFRESHES,
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(state) = state else {
        return Ok(RefreshOutcome::NotComposio);
    };
    if state.throttled {
        return Ok(RefreshOutcome::Throttled);
    }
    if state.daily_limit {
        // A daily link at its limit may have just bought credits: check its
        // cadence on the next pass rather than up to an hour later. At most
        // once per [`LIMITED_RECHECK_SECS`], so pressing Refresh again does
        // not ask the platform on every pass.
        sqlx::query!(
            r#"UPDATE email_link_sync_policy SET cadence_checked_at = NULL
            WHERE link_id = $1 AND cadence_checked_at <= now() - make_interval(secs => $2)"#,
            link_id,
            LIMITED_RECHECK_SECS,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(RefreshOutcome::DailyLimit);
    }
    sqlx::query!(
        r#"UPDATE email_link_sync_policy SET last_manual_at = now(), next_poll_at = now(),
            manual_refreshes = CASE
                WHEN manual_refresh_day IS NOT DISTINCT FROM (now() AT TIME ZONE 'utc')::date
                THEN manual_refreshes + 1 ELSE 1 END,
            manual_refresh_day = (now() AT TIME ZONE 'utc')::date,
            cadence_checked_at = CASE
                WHEN cadence_checked_at <= now() - make_interval(secs => $2) THEN NULL
                ELSE cadence_checked_at END
        WHERE link_id = $1"#,
        link_id,
        cadence::RECHECK.as_secs_f64(),
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        r#"UPDATE email_sync_streams s SET next_run_at = now()
        FROM email_links l WHERE l.id = $1 AND s.link_id = l.id AND s.generation = l.sync_generation
            AND s.next_run_at > now()"#,
        link_id,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        r#"UPDATE calendar_outlook_work w SET next_run_at = now()
        FROM calendar_accounts a WHERE a.email_link_id = $1 AND w.account_id = a.id
            AND w.next_run_at > now()"#,
        link_id,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(RefreshOutcome::Refreshed)
}

/// A Composio link's schedule, as the mail view shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSchedule {
    /// The link.
    pub link_id: Uuid,
    /// When mail last finished syncing, if it has.
    pub last_synced_at: Option<DateTime<Utc>>,
    /// The poll interval in seconds.
    pub interval_seconds: i32,
    /// When "Refresh now" was last used.
    pub last_manual_at: Option<DateTime<Utc>>,
    /// Set when polling has stopped until the user reconnects.
    pub paused_reason: Option<String>,
}

/// The schedules of the Composio links `user` can open. Mail's last sync is
/// the Gmail poll's last success, or for Outlook the latest finished mail
/// stream round.
pub async fn schedules_for_user(db: &PgPool, user: &str) -> sqlx::Result<Vec<LinkSchedule>> {
    sqlx::query_as!(
        LinkSchedule,
        r#"SELECT p.link_id,
            COALESCE(p.last_success_at, (SELECT max(s.last_completed_at) FROM email_sync_streams s
                WHERE s.link_id = l.id AND s.generation = l.sync_generation)) AS last_synced_at,
            COALESCE(p.interval_seconds, $2) AS "interval_seconds!",
            p.last_manual_at, p.paused_reason
        FROM email_link_sync_policy p JOIN email_links l ON l.id = p.link_id
        WHERE l.macro_id = $1 OR EXISTS (SELECT 1 FROM macro_user_links u
            WHERE u.link_id = l.id AND u.primary_macro_id = $1)
        ORDER BY p.link_id"#,
        user,
        DEFAULT_INTERVAL_SECS as i32,
    )
    .fetch_all(db)
    .await
}
