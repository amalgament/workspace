//! Deleting Composio accounts a link no longer uses, durably. A delete that
//! fails is queued in `composio_account_deletions` and retried by the pubsub
//! workers' Gmail poll loop until Composio confirms, so a failure never
//! leaves a grant at Composio unnoticed.

use pipedream_mcp::domain::ports::PipedreamConnect;
use sqlx::PgPool;

/// How many queued deletions one pass retries.
const RETRY_BATCH: i64 = 20;
/// Attempts before a queued deletion is given up on, with an error logged:
/// about two weeks at the longest backoff.
const MAX_ATTEMPTS: i32 = 20;
/// The wait before the first retry, in seconds; it doubles per attempt.
const FIRST_RETRY_DELAY_SECS: f64 = 60.0;
/// The longest wait between attempts, in seconds.
const MAX_RETRY_DELAY_SECS: f64 = 24.0 * 3600.0;

/// Delete `account_ids` at Composio; each one that fails is queued for retry.
pub async fn delete_accounts<C: PipedreamConnect>(
    composio: &C,
    db: &PgPool,
    account_ids: &[String],
) {
    for account_id in account_ids {
        if let Err(error) = composio.delete_account(account_id).await {
            tracing::warn!(error = ?error, %account_id, "failed to delete a Composio account; queued for retry");
            queue(db, account_id)
                .await
                .inspect_err(|error| {
                    tracing::error!(error = ?error, %account_id, "failed to queue a Composio account deletion; the account is left at Composio");
                })
                .ok();
        }
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "runtime query: the table's migration is not in the offline cache yet"
)]
async fn queue(db: &PgPool, account_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO composio_account_deletions (connected_account_id) VALUES ($1)
        ON CONFLICT (connected_account_id) DO NOTHING",
    )
    .bind(account_id)
    .execute(db)
    .await
    .map(|_| ())
}

/// Retry the due queued deletions. Returns how many Composio confirmed.
#[tracing::instrument(name = "composio.retry_account_deletions", skip_all, err)]
#[expect(
    clippy::disallowed_methods,
    reason = "runtime queries: the table's migration is not in the offline cache yet"
)]
pub async fn retry_due<C: PipedreamConnect>(composio: &C, db: &PgPool) -> sqlx::Result<usize> {
    // Claiming pushes each row's next attempt out first, so a crash mid-pass
    // only delays it and two workers never retry the same row at once.
    let due: Vec<(String, i32)> = sqlx::query_as(
        "UPDATE composio_account_deletions d
        SET attempts = d.attempts + 1,
            next_attempt_at = now()
                + make_interval(secs => LEAST($2 * power(2, LEAST(d.attempts, 20)), $3))
        WHERE d.connected_account_id IN (
            SELECT connected_account_id FROM composio_account_deletions
            WHERE next_attempt_at <= now()
            ORDER BY next_attempt_at
            LIMIT $1
            FOR UPDATE SKIP LOCKED)
        RETURNING d.connected_account_id, d.attempts",
    )
    .bind(RETRY_BATCH)
    .bind(FIRST_RETRY_DELAY_SECS)
    .bind(MAX_RETRY_DELAY_SECS)
    .fetch_all(db)
    .await?;
    let mut deleted = 0;
    for (account_id, attempts) in due {
        // A reconnect can attach a previously queued account again. Only a
        // disconnecting link still intends for its grant to be revoked.
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM email_link_composio_accounts a
                JOIN email_links l ON l.id = a.link_id
                WHERE a.connected_account_id = $1
                  AND l.disconnect_requested_at IS NULL AND l.deleting_at IS NULL
            )",
        )
        .bind(&account_id)
        .fetch_one(db)
        .await?;
        if active {
            sqlx::query("DELETE FROM composio_account_deletions WHERE connected_account_id = $1")
                .bind(&account_id)
                .execute(db)
                .await?;
            continue;
        }
        let done = match composio.delete_account(&account_id).await {
            Ok(()) => {
                deleted += 1;
                true
            }
            Err(error) if attempts >= MAX_ATTEMPTS => {
                tracing::error!(error = ?error, %account_id, attempts, "gave up deleting a Composio account; it is left at Composio");
                true
            }
            Err(error) => {
                tracing::warn!(error = ?error, %account_id, attempts, "a Composio account deletion failed again");
                false
            }
        };
        if done {
            sqlx::query("DELETE FROM composio_account_deletions WHERE connected_account_id = $1")
                .bind(&account_id)
                .execute(db)
                .await?;
        }
    }
    Ok(deleted)
}

#[cfg(test)]
mod test;
