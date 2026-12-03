//! How often a Composio link syncs. Each sync is a paid proxy call, so a
//! link whose owner's organization has never bought credits syncs once a day
//! ([`FREE_INTERVAL_SECS`]) plus "Refresh now"; once it has bought credits,
//! hourly (the default interval, a NULL `interval_seconds`).
//!
//! A sweep asks the platform (the authentication service's import check,
//! "has this organization ever bought credits") for every link not yet known
//! to have purchased: a new link on the next pass, any other once
//! [`RECHECK`] has passed, and a link at once after "Refresh now". Every sync loop
//! (Gmail poll, Outlook mail, Google and Outlook calendar) reads the interval,
//! so all of them follow the decision.

use super::FREE_INTERVAL_SECS;
use authentication_service_client::amalgament_credits::PlatformImportCheck;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(test)]
mod test;

/// How long a link waits before its owner is asked again.
pub const RECHECK: Duration = Duration::from_secs(3600);

/// How many links one pass claims.
const CLAIM_BATCH: i64 = 100;

/// How long the sweep waits after a pass that found less than a batch.
const IDLE: Duration = Duration::from_secs(60);

/// How often a link syncs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cadence {
    /// The organization has bought credits: hourly, and never asked again.
    Purchased,
    /// Outside the platform on a deployment that does not meter AI: hourly,
    /// asked again later.
    Hourly,
    /// Never bought credits, or outside the platform on a deployment that
    /// meters every AI feature: once a day.
    Daily,
}

/// The cadence the platform's answer sets; `None` (no answer) keeps the
/// link's current interval, so an outage never moves a link either way.
/// `metered` is whether the deployment meters every AI feature
/// (`ENABLE_AI_USAGE_ENFORCEMENT=every_feature`): there a person outside the
/// platform has no credits either and syncs daily.
pub fn cadence_for(check: Option<PlatformImportCheck>, metered: bool) -> Option<Cadence> {
    match check? {
        PlatformImportCheck::Purchased => Some(Cadence::Purchased),
        PlatformImportCheck::NotLinked if metered => Some(Cadence::Daily),
        PlatformImportCheck::NotLinked => Some(Cadence::Hourly),
        PlatformImportCheck::NotPurchased => Some(Cadence::Daily),
    }
}

/// A link due a cadence check, and the user who owns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DueLink {
    /// The link.
    pub link_id: Uuid,
    /// Its owner, `email_links.macro_id`.
    pub macro_id: String,
}

/// Claim up to `limit` links due a cadence check: never checked, or checked
/// more than `recheck` ago, and not yet known to have purchased. Claiming
/// stamps `cadence_checked_at`, so another worker skips them and a failed
/// check is retried after `recheck`.
pub async fn claim_due_checks(
    db: &PgPool,
    limit: i64,
    recheck: Duration,
) -> sqlx::Result<Vec<DueLink>> {
    sqlx::query_as!(
        DueLink,
        r#"WITH due AS (
            SELECT p.link_id FROM email_link_sync_policy p
            JOIN email_links l ON l.id = p.link_id
            WHERE p.purchase_seen_at IS NULL AND l.deleting_at IS NULL
              AND (p.cadence_checked_at IS NULL
                OR p.cadence_checked_at <= now() - make_interval(secs => $2))
            ORDER BY p.cadence_checked_at NULLS FIRST
            LIMIT $1
            FOR UPDATE OF p SKIP LOCKED
        )
        UPDATE email_link_sync_policy p SET cadence_checked_at = now()
        FROM due, email_links l
        WHERE p.link_id = due.link_id AND l.id = p.link_id
        RETURNING p.link_id, l.macro_id"#,
        limit,
        recheck.as_secs_f64(),
    )
    .fetch_all(db)
    .await
}

/// Set `links` to `cadence`. Moving a link from daily to hourly also brings
/// each sync loop's next run to within an hour, so the new cadence starts
/// without waiting out the old day.
pub async fn apply_cadence(db: &PgPool, links: &[Uuid], cadence: Cadence) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    match cadence {
        Cadence::Daily => {
            sqlx::query!(
                r#"UPDATE email_link_sync_policy SET interval_seconds = $2
                WHERE link_id = ANY($1) AND purchase_seen_at IS NULL"#,
                links,
                FREE_INTERVAL_SECS as i32,
            )
            .execute(&mut *tx)
            .await?;
        }
        Cadence::Hourly | Cadence::Purchased => {
            let moved = sqlx::query_scalar!(
                r#"SELECT link_id FROM email_link_sync_policy
                WHERE link_id = ANY($1) AND interval_seconds IS NOT NULL FOR UPDATE"#,
                links,
            )
            .fetch_all(&mut *tx)
            .await?;
            sqlx::query!(
                r#"UPDATE email_link_sync_policy SET interval_seconds = NULL,
                    purchase_seen_at = CASE WHEN $2 THEN COALESCE(purchase_seen_at, now())
                        ELSE purchase_seen_at END
                WHERE link_id = ANY($1)"#,
                links,
                cadence == Cadence::Purchased,
            )
            .execute(&mut *tx)
            .await?;
            // Never sooner than now: a Gmail poll in flight holds its claim
            // in `next_poll_at` for less than an hour, and keeps it.
            sqlx::query!(
                r#"UPDATE email_link_sync_policy
                SET next_poll_at = LEAST(next_poll_at, now() + interval '1 hour')
                WHERE link_id = ANY($1)"#,
                &moved,
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query!(
                r#"UPDATE email_sync_streams s
                SET next_run_at = LEAST(s.next_run_at, now() + interval '1 hour')
                FROM email_links l WHERE l.id = ANY($1) AND s.link_id = l.id
                    AND s.generation = l.sync_generation"#,
                &moved,
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query!(
                r#"UPDATE calendar_outlook_work w
                SET next_run_at = LEAST(w.next_run_at, now() + interval '1 hour')
                FROM calendar_accounts a WHERE a.email_link_id = ANY($1) AND w.account_id = a.id"#,
                &moved,
            )
            .execute(&mut *tx)
            .await?;
            // Google Calendar compares its last sync with the interval, so
            // it follows without a change here.
        }
    }
    tx.commit().await
}

/// One pass: claim due links, ask `check` once per owner, and set each
/// owner's links to the answer's cadence. `check` returns `None` when the
/// platform could not answer. Returns how many links were claimed. One
/// owner's failure is logged and never stops the rest.
#[tracing::instrument(name = "composio_mail.sync_cadence", skip_all, fields(claimed = tracing::field::Empty, changed = tracing::field::Empty), err)]
pub async fn sweep<Check>(
    db: &PgPool,
    metered: bool,
    check: impl Fn(String) -> Check,
) -> sqlx::Result<usize>
where
    Check: Future<Output = Option<PlatformImportCheck>>,
{
    let due = claim_due_checks(db, CLAIM_BATCH, RECHECK).await?;
    let claimed = due.len();
    let mut by_owner: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();
    for link in due {
        by_owner
            .entry(link.macro_id)
            .or_default()
            .push(link.link_id);
    }
    let mut changed = 0;
    for (owner, links) in by_owner {
        let Some(cadence) = cadence_for(check(owner).await, metered) else {
            continue;
        };
        match apply_cadence(db, &links, cadence).await {
            Ok(()) => changed += links.len(),
            Err(error) => {
                tracing::warn!(error = ?error, links = ?links, "failed to set a sync cadence");
            }
        }
    }
    tracing::Span::current()
        .record("claimed", claimed)
        .record("changed", changed);
    Ok(claimed)
}

/// Keep every Composio link's cadence current, asking the platform through
/// `auth`; `metered` as in [`cadence_for`].
pub async fn run(
    db: PgPool,
    auth: authentication_service_client::AuthServiceClient,
    metered: bool,
    cancellation: CancellationToken,
) {
    let auth = &auth;
    let check = move |user: String| async move {
        auth.amalgament_import_check(&user)
            .await
            .inspect_err(|error| {
                tracing::warn!(error = ?error, "credit purchase check unavailable; sync cadence kept");
            })
            .ok()
    };
    loop {
        let claimed = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return,
            result = sweep(&db, metered, check) => result.unwrap_or(0),
        };
        if claimed < CLAIM_BATCH as usize {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return,
                _ = tokio::time::sleep(IDLE) => {},
            }
        }
    }
}
