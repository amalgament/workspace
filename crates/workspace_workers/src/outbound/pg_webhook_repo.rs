//! Postgres worker webhooks: `worker_webhooks` rows, one live per worker,
//! found by the SHA-256 of their token, and `worker_webhook_deliveries`, the
//! record of each call and the durable queue of the runs they start.

#[cfg(all(test, feature = "inbound", feature = "tokens"))]
mod test;

use std::str::FromStr;

use chrono::{DateTime, Utc};
use std::sync::Arc;

use custom_connections::domain::ports::SecretSealer;
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::webhook::models::{
    BODY_KEY_WINDOW, Claim, DeliveryOutcome, DeliveryRecord, KeySource, LeasedDelivery,
    LiveWebhook, NewDelivery, NewWebhook, RUN_LEASE, RecordOutcome, WorkerWebhook,
};
use crate::domain::webhook::ports::WorkerWebhookRepo;

/// Why the Postgres webhooks adapter failed.
#[derive(Debug, thiserror::Error)]
pub enum PgWebhookError {
    /// The database failed.
    #[error("worker webhook storage failed")]
    Database(#[from] sqlx::Error),
    /// A stored webhook holds a value this code does not know.
    #[error("stored worker webhook is malformed: {0}")]
    Malformed(String),
    /// A call's body could not be sealed.
    #[error("a webhook call's body could not be sealed: {0:?}")]
    Seal(rootcause::Report),
}

/// The Postgres worker webhooks repository. A call's body and headers are
/// stored only sealed (`sealed_payload`, bound to the team and the
/// webhook), and opened only when a host leases the call to run it.
#[derive(Clone)]
pub struct PgWebhookRepo {
    pool: PgPool,
    sealer: Arc<dyn SecretSealer>,
}

impl std::fmt::Debug for PgWebhookRepo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgWebhookRepo").finish_non_exhaustive()
    }
}

impl PgWebhookRepo {
    /// The repository over `pool`, sealing bodies with `sealer`. With a
    /// sealer that is not available (no key), no call is taken.
    pub fn new(pool: PgPool, sealer: Arc<dyn SecretSealer>) -> Self {
        Self { pool, sealer }
    }
}

/// What a call's body and headers are sealed under: its team and webhook, so
/// a sealed payload moved to another row never opens.
pub fn delivery_context(team: Uuid, webhook: Uuid) -> Vec<u8> {
    format!("worker-webhook-delivery:v1:{team}:{webhook}").into_bytes()
}

/// A call's body and headers as sealed.
#[derive(serde::Serialize, serde::Deserialize)]
struct Payload {
    body: String,
    headers: Option<serde_json::Value>,
}

impl PgWebhookRepo {
    /// The call's body and headers, sealed; `None` when it keeps none.
    async fn seal(&self, call: &NewDelivery) -> Result<Option<Vec<u8>>, PgWebhookError> {
        let Some(body) = &call.raw_body else {
            return Ok(None);
        };
        let plaintext = zeroize::Zeroizing::new(
            serde_json::to_vec(&Payload {
                body: body.clone(),
                headers: call.headers.clone(),
            })
            .map_err(|error| PgWebhookError::Malformed(error.to_string()))?,
        );
        self.sealer
            .seal(&delivery_context(call.team_id, call.webhook_id), &plaintext)
            .await
            .map(Some)
            .map_err(PgWebhookError::Seal)
    }

    /// A leased call's body and headers, opened: `Ok(None)` when it holds
    /// none, `Err(())` when it holds one that did not open now (the key
    /// service failed, or the bytes do not read), so the call is tried again
    /// rather than dropped.
    async fn open(&self, row: &LeasedRow) -> Result<Option<Payload>, ()> {
        let Some(sealed) = row.sealed_payload.as_deref() else {
            return Ok(None);
        };
        let opened = self
            .sealer
            .open(&delivery_context(row.team_id, row.webhook_id), sealed)
            .await
            .map_err(|error| {
                tracing::error!(error = ?error, delivery_id = %row.id, "a webhook call's body did not open; it will be tried again");
            })?;
        let opened = zeroize::Zeroizing::new(opened);
        serde_json::from_slice(&opened).map(Some).map_err(|_| {
            tracing::error!(delivery_id = %row.id, "a webhook call's opened body did not read; it will be tried again");
        })
    }
}

struct WebhookRow {
    id: Uuid,
    worker_id: Uuid,
    display_id: String,
    created_by: String,
    created_at: DateTime<Utc>,
    rotated_at: Option<DateTime<Utc>>,
    last_delivery_at: Option<DateTime<Utc>>,
    last_delivery_outcome: Option<String>,
}

impl WebhookRow {
    fn into_webhook(self) -> Result<WorkerWebhook, PgWebhookError> {
        let last_delivery_outcome = self
            .last_delivery_outcome
            .map(|outcome| {
                DeliveryOutcome::from_str(&outcome).map_err(|_| PgWebhookError::Malformed(outcome))
            })
            .transpose()?;
        Ok(WorkerWebhook {
            id: self.id,
            worker_id: self.worker_id,
            display_id: self.display_id,
            created_by: self.created_by,
            created_at: self.created_at,
            rotated_at: self.rotated_at,
            last_delivery_at: self.last_delivery_at,
            last_delivery_outcome,
        })
    }
}

struct LeasedRow {
    id: Uuid,
    webhook_id: Uuid,
    worker_id: Uuid,
    team_id: Uuid,
    created_by: String,
    webhook_live: bool,
    run_id: Uuid,
    received_at: DateTime<Utc>,
    content_type: String,
    size_bytes: i32,
    body_sha256: Vec<u8>,
    sealed_payload: Option<Vec<u8>>,
    deferrals: i16,
    already_started: bool,
}

impl LeasedRow {
    fn into_leased(
        self,
        payload: Result<Option<Payload>, ()>,
    ) -> Result<LeasedDelivery, PgWebhookError> {
        let payload_unreadable = payload.is_err();
        let (raw_body, headers) = match payload {
            Ok(Some(payload)) => (Some(payload.body), payload.headers),
            Ok(None) | Err(()) => (None, None),
        };
        let body_sha256 = <[u8; 32]>::try_from(self.body_sha256.as_slice())
            .map_err(|_| PgWebhookError::Malformed("body hash".to_owned()))?;
        Ok(LeasedDelivery {
            id: self.id,
            webhook_id: self.webhook_id,
            worker_id: self.worker_id,
            team_id: self.team_id,
            created_by: self.created_by,
            webhook_live: self.webhook_live,
            run_id: self.run_id,
            received_at: self.received_at,
            content_type: self.content_type,
            size_bytes: self.size_bytes,
            body_sha256,
            raw_body,
            headers,
            deferrals: self.deferrals,
            already_started: self.already_started,
            payload_unreadable,
        })
    }
}

struct RecordRow {
    received_at: DateTime<Utc>,
    size_bytes: i32,
    outcome: String,
}

/// How often a claim retries when the holder it conflicted with let its key
/// go before it could be read.
const CLAIM_ATTEMPTS: usize = 3;

/// Postgres' unique-violation code.
const UNIQUE_VIOLATION: &str = "23505";

impl WorkerWebhookRepo for PgWebhookRepo {
    type Err = PgWebhookError;

    fn stores_bodies(&self) -> bool {
        self.sealer.available()
    }

    async fn live(&self, worker: Uuid) -> Result<Option<WorkerWebhook>, Self::Err> {
        sqlx::query_as!(
            WebhookRow,
            "SELECT id, worker_id, display_id, created_by, created_at, rotated_at,
                    last_delivery_at, last_delivery_outcome
             FROM worker_webhooks WHERE worker_id = $1 AND revoked_at IS NULL",
            worker
        )
        .fetch_optional(&self.pool)
        .await?
        .map(WebhookRow::into_webhook)
        .transpose()
    }

    async fn create(&self, webhook: &NewWebhook) -> Result<bool, Self::Err> {
        let inserted = sqlx::query!(
            "INSERT INTO worker_webhooks
                 (id, worker_id, team_id, token_hash, display_id, created_by)
             VALUES ($1, $2, $3, $4, $5, $6)",
            webhook.id,
            webhook.worker_id,
            webhook.team_id,
            &webhook.token_hash[..],
            webhook.display_id,
            webhook.created_by,
        )
        .execute(&self.pool)
        .await;
        match inserted {
            Ok(_) => Ok(true),
            // The worker already has a live webhook.
            Err(sqlx::Error::Database(error))
                if error.code().as_deref() == Some(UNIQUE_VIOLATION) =>
            {
                Ok(false)
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn rotate(
        &self,
        worker: Uuid,
        token_hash: [u8; 32],
        display_id: &str,
    ) -> Result<Option<WorkerWebhook>, Self::Err> {
        sqlx::query_as!(
            WebhookRow,
            "UPDATE worker_webhooks
             SET token_hash = $2, display_id = $3, rotated_at = now()
             WHERE worker_id = $1 AND revoked_at IS NULL
             RETURNING id, worker_id, display_id, created_by, created_at, rotated_at,
                       last_delivery_at, last_delivery_outcome",
            worker,
            &token_hash[..],
            display_id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(WebhookRow::into_webhook)
        .transpose()
    }

    async fn revoke(&self, worker: Uuid) -> Result<bool, Self::Err> {
        let revoked = sqlx::query!(
            "UPDATE worker_webhooks SET enabled = false, revoked_at = now()
             WHERE worker_id = $1 AND revoked_at IS NULL",
            worker
        )
        .execute(&self.pool)
        .await?;
        Ok(revoked.rows_affected() > 0)
    }

    async fn by_token_hash(&self, token_hash: [u8; 32]) -> Result<Option<LiveWebhook>, Self::Err> {
        Ok(sqlx::query_as!(
            LiveWebhook,
            "SELECT id, worker_id, team_id, created_by FROM worker_webhooks
             WHERE token_hash = $1 AND enabled AND revoked_at IS NULL",
            &token_hash[..]
        )
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn record_outcome(
        &self,
        webhook: Uuid,
        outcome: DeliveryOutcome,
    ) -> Result<(), Self::Err> {
        sqlx::query!(
            "UPDATE worker_webhooks SET last_delivery_at = now(), last_delivery_outcome = $2
             WHERE id = $1",
            webhook,
            outcome.as_ref()
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn take_call(&self, webhook: Uuid, limit: i32) -> Result<bool, Self::Err> {
        // One conditional statement, so concurrent calls on any host count
        // once each: a window older than a minute starts over, and a full
        // one matches no row, so a call past the cap writes nothing.
        let taken = sqlx::query_scalar!(
            r#"UPDATE worker_webhooks
               SET window_count = CASE
                       WHEN window_started_at IS NULL
                            OR window_started_at <= now() - interval '1 minute' THEN 1
                       ELSE window_count + 1 END,
                   window_started_at = CASE
                       WHEN window_started_at IS NULL
                            OR window_started_at <= now() - interval '1 minute' THEN now()
                       ELSE window_started_at END
               WHERE id = $1
                 AND (window_started_at IS NULL
                      OR window_started_at <= now() - interval '1 minute'
                      OR window_count < $2)
               RETURNING id"#,
            webhook,
            limit
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(taken.is_some())
    }

    async fn record_refused(
        &self,
        call: &NewDelivery,
        outcome: RecordOutcome,
    ) -> Result<(), Self::Err> {
        let mut connection = self.pool.acquire().await?;
        let mut outline = call.clone();
        outline.raw_body = None;
        outline.headers = None;
        insert_delivery(&mut connection, &outline, None, false, outcome, None).await?;
        Ok(())
    }

    async fn claim(&self, call: &NewDelivery) -> Result<Claim, Self::Err> {
        let window_start = Utc::now() - BODY_KEY_WINDOW;
        // Sealed once, before any transaction, so no transaction waits on
        // the key service.
        let sealed = self.seal(call).await?;
        for _ in 0..CLAIM_ATTEMPTS {
            let mut transaction = self.pool.begin().await?;
            if call.key_source == KeySource::Body {
                // A body repeats only within its window: an older holder lets
                // the key go, so the same body later runs again.
                sqlx::query!(
                    "UPDATE worker_webhook_deliveries SET claims_key = false
                     WHERE webhook_id = $1 AND idempotency_key = $2 AND claims_key
                       AND key_source = 'body' AND received_at <= $3",
                    call.webhook_id,
                    call.idempotency_key,
                    window_start,
                )
                .execute(&mut *transaction)
                .await?;
            }
            // No read before the write: the partial unique index decides.
            if insert_delivery(
                &mut transaction,
                call,
                sealed.as_deref(),
                true,
                RecordOutcome::Queued,
                Some(call.run_id),
            )
            .await?
            {
                transaction.commit().await?;
                return Ok(Claim::Claimed);
            }
            let holder = sqlx::query_scalar!(
                "SELECT run_id FROM worker_webhook_deliveries
                 WHERE webhook_id = $1 AND idempotency_key = $2 AND claims_key",
                call.webhook_id,
                call.idempotency_key,
            )
            .fetch_optional(&mut *transaction)
            .await?
            .flatten();
            let Some(run_id) = holder else {
                // The holder let its key go in between; try again.
                transaction.rollback().await?;
                continue;
            };
            // A repeat keeps its hash and size, never its body.
            let mut outline = call.clone();
            outline.raw_body = None;
            outline.headers = None;
            insert_delivery(
                &mut transaction,
                &outline,
                None,
                false,
                RecordOutcome::Duplicate,
                Some(run_id),
            )
            .await?;
            transaction.commit().await?;
            return Ok(Claim::Duplicate { run_id });
        }
        Err(PgWebhookError::Malformed(
            "a webhook call's key kept changing hands".to_owned(),
        ))
    }

    async fn lease(
        &self,
        only: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<LeasedDelivery>, Self::Err> {
        let mut transaction = self.pool.begin().await?;
        // Due queued runs, and starting runs whose host's lease ran out,
        // taken for this host; SKIP LOCKED lets hosts share the queue.
        let rows = sqlx::query_as!(
            LeasedRow,
            r#"WITH due AS (
                   SELECT id FROM worker_webhook_deliveries
                   WHERE ($1::UUID IS NULL OR id = $1)
                     AND ((outcome = 'queued' AND next_attempt_at <= now())
                          OR (outcome = 'starting' AND lease_until <= now()))
                   ORDER BY next_attempt_at
                   LIMIT $2
                   FOR UPDATE SKIP LOCKED
               )
               UPDATE worker_webhook_deliveries AS delivery
               SET outcome = 'starting', lease_until = now() + $3::BIGINT * interval '1 second'
               FROM due, worker_webhooks AS hook
               WHERE delivery.id = due.id AND hook.id = delivery.webhook_id
               RETURNING delivery.id, delivery.webhook_id, delivery.worker_id,
                         delivery.team_id, hook.created_by,
                         (hook.enabled AND hook.revoked_at IS NULL
                          AND (hook.rotated_at IS NULL
                               OR hook.rotated_at < delivery.received_at)) AS "webhook_live!",
                         delivery.run_id AS "run_id!", delivery.received_at,
                         delivery.content_type, delivery.size_bytes, delivery.body_sha256,
                         delivery.sealed_payload, delivery.deferrals,
                         EXISTS(SELECT 1 FROM worker_runs AS run
                                WHERE run.id = delivery.run_id
                                  AND run.status <> 'busy') AS "already_started!""#,
            only,
            limit,
            RUN_LEASE.num_seconds(),
        )
        .fetch_all(&mut *transaction)
        .await?;
        // A run that could not start left a busy record under the id the
        // sender holds; it is replaced by the next attempt under that id.
        let retried: Vec<Uuid> = rows
            .iter()
            .filter(|row| !row.already_started)
            .map(|row| row.run_id)
            .collect();
        sqlx::query!(
            "DELETE FROM worker_runs WHERE id = ANY($1) AND status = 'busy'",
            &retried
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        let mut leased = Vec::with_capacity(rows.len());
        for row in rows {
            let payload = self.open(&row).await;
            leased.push(row.into_leased(payload)?);
        }
        Ok(leased)
    }

    async fn requeue(&self, delivery: Uuid) -> Result<(), Self::Err> {
        sqlx::query!(
            "UPDATE worker_webhook_deliveries
             SET outcome = 'queued', lease_until = NULL,
                 deferrals = LEAST(deferrals + 1, 32),
                 -- 30 seconds, doubling, at most 5 minutes, as for event runs.
                 next_attempt_at = now() + LEAST(
                     interval '30 seconds' * power(2, LEAST(deferrals, 10)),
                     interval '5 minutes'
                 )
             -- Only while this host's lease holds: once it ran out another
             -- host may have taken the call.
             WHERE id = $1 AND outcome = 'starting' AND lease_until > now()",
            delivery
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn finish_delivery(
        &self,
        delivery: Uuid,
        outcome: RecordOutcome,
    ) -> Result<(), Self::Err> {
        // The body and headers go once the run read them; only a run that
        // could not start in time lets its key go, so the sender's retry runs.
        let keeps_key = !matches!(outcome, RecordOutcome::NotStarted);
        sqlx::query!(
            "UPDATE worker_webhook_deliveries
             SET outcome = $2, raw_body = NULL, input_headers = NULL, sealed_payload = NULL,
                 lease_until = NULL,
                 next_attempt_at = NULL, claims_key = claims_key AND $3
             WHERE id = $1",
            delivery,
            outcome.as_ref(),
            keeps_key,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn recent_deliveries(
        &self,
        worker: Uuid,
        limit: i64,
    ) -> Result<Vec<DeliveryRecord>, Self::Err> {
        sqlx::query_as!(
            RecordRow,
            "SELECT received_at, size_bytes, outcome FROM worker_webhook_deliveries
             WHERE worker_id = $1 ORDER BY received_at DESC LIMIT $2",
            worker,
            limit
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(DeliveryRecord {
                received_at: row.received_at,
                size_bytes: row.size_bytes,
                outcome: RecordOutcome::from_str(&row.outcome)
                    .map_err(|_| PgWebhookError::Malformed(row.outcome))?,
            })
        })
        .collect()
    }

    async fn purge_deliveries(&self, before: DateTime<Utc>) -> Result<u64, Self::Err> {
        // Rows still holding a run to happen stay until it does.
        let purged = sqlx::query!(
            "DELETE FROM worker_webhook_deliveries
             WHERE received_at < $1 AND outcome NOT IN ('queued', 'starting')",
            before
        )
        .execute(&self.pool)
        .await?;
        Ok(purged.rows_affected())
    }
}

/// Store one call's record. The only place a body is written, so a sealer
/// can wrap it here. False when its key is already held (`claims` only).
async fn insert_delivery(
    connection: &mut sqlx::PgConnection,
    call: &NewDelivery,
    sealed: Option<&[u8]>,
    claims: bool,
    outcome: RecordOutcome,
    run_id: Option<Uuid>,
) -> Result<bool, PgWebhookError> {
    let queued = matches!(outcome, RecordOutcome::Queued);
    let inserted = sqlx::query_scalar!(
        "INSERT INTO worker_webhook_deliveries
             (id, webhook_id, worker_id, team_id, content_type, size_bytes, body_sha256,
              idempotency_key, key_source, claims_key, sealed_payload, outcome,
              run_id, next_attempt_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
                 CASE WHEN $14 THEN now() END)
         ON CONFLICT (webhook_id, idempotency_key) WHERE claims_key DO NOTHING
         RETURNING id",
        call.id,
        call.webhook_id,
        call.worker_id,
        call.team_id,
        call.content_type,
        call.size_bytes,
        &call.body_sha256[..],
        call.idempotency_key,
        call.key_source.as_ref(),
        claims,
        sealed,
        outcome.as_ref(),
        run_id,
        queued,
    )
    .fetch_optional(connection)
    .await?;
    Ok(inserted.is_some())
}
