//! Postgres worker runs: `worker_runs` rows, with the team limits counted
//! and the run stored under one per-team lock.

#[cfg(test)]
mod test;

use std::str::FromStr;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::run::models::{
    Admission, ConnectionOutcome, ConnectionSlot, CrmSlot, Finished, NewConnectionCall, NewRun,
    RunProfile, RunStatus, RunTrigger, TEAM_MINUTES_PER_DAY, TEAM_RUNNING, TEAM_RUNS_PER_HOUR,
    WORKER_CONNECTION_CALLS_PER_DAY, WORKER_CONNECTION_WRITES_PER_DAY, WORKER_CRM_WRITES_PER_DAY,
    WORKER_RUNS_PER_HOUR, WORKER_SENDS_PER_DAY_CEILING, WORKER_SENDS_PER_DAY_DEFAULT, WorkerRun,
};
use crate::domain::run::ports::{KeyLock, UnsettledRun, WorkerRunRepo};

/// Why the Postgres runs adapter failed.
#[derive(Debug, thiserror::Error)]
pub enum PgRunError {
    /// The database failed.
    #[error("worker run storage failed")]
    Database(#[from] sqlx::Error),
    /// A stored run holds a value this code does not know.
    #[error("stored worker run is malformed: {0}")]
    Malformed(String),
}

/// The Postgres worker runs repository.
#[derive(Debug, Clone)]
pub struct PgRunRepo {
    pool: PgPool,
    /// Key locks wait and hold here, never in `pool`: an upsert holds its
    /// lock while it writes through `pool`, so lock holders and waiters
    /// can never use up the connections the writes need.
    locks: PgPool,
}

impl PgRunRepo {
    /// The repository over `pool`.
    pub fn new(pool: PgPool) -> Self {
        let locks = sqlx::postgres::PgPoolOptions::new()
            .max_connections(KEY_LOCK_CONNECTIONS)
            .connect_lazy_with((*pool.connect_options()).clone());
        Self { pool, locks }
    }
}

/// Connections the key locks of one repository may hold at once; more
/// upserts at once wait for one.
const KEY_LOCK_CONNECTIONS: u32 = 4;

/// A key lock held by an open transaction's advisory lock: committing or
/// rolling back the transaction ends it.
pub struct PgKeyLock {
    transaction: Option<sqlx::Transaction<'static, sqlx::Postgres>>,
}

impl KeyLock for PgKeyLock {
    async fn release(mut self) {
        if let Some(transaction) = self.transaction.take()
            && let Err(error) = transaction.commit().await
        {
            // The connection is closed or broken; either ends the lock.
            tracing::warn!(error = ?error, "could not end a key lock's transaction");
        }
    }
}

impl Drop for PgKeyLock {
    fn drop(&mut self) {
        // Dropped unreleased, such as when the caller went away mid-call: end
        // the transaction now, rather than when its connection is next used,
        // so the lock does not wait in the pool.
        if let Some(transaction) = self.transaction.take()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(async move {
                if let Err(error) = transaction.rollback().await {
                    tracing::warn!(error = ?error, "could not end a dropped key lock's transaction");
                }
            });
        }
    }
}

struct RunRow {
    id: Uuid,
    worker_id: Uuid,
    version: i32,
    team_id: Option<Uuid>,
    run_as: String,
    trigger: String,
    routine_id: Option<Uuid>,
    profile: String,
    status: String,
    input: Option<serde_json::Value>,
    result: Option<serde_json::Value>,
    error: Option<String>,
    logs: Option<String>,
    truncated: bool,
    api_calls: i32,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    duration_ms: Option<i32>,
}

fn parse<T: FromStr>(value: &str) -> Result<T, PgRunError> {
    T::from_str(value).map_err(|_| PgRunError::Malformed(value.to_owned()))
}

impl RunRow {
    fn into_run(self) -> Result<WorkerRun, PgRunError> {
        Ok(WorkerRun {
            id: self.id,
            worker_id: self.worker_id,
            version: self.version,
            team_id: self.team_id,
            run_as: self.run_as,
            trigger: parse::<RunTrigger>(&self.trigger)?,
            routine_id: self.routine_id,
            profile: parse::<RunProfile>(&self.profile)?,
            status: parse::<RunStatus>(&self.status)?,
            input: self.input,
            result: self.result,
            error: self.error,
            logs: self.logs,
            truncated: self.truncated,
            api_calls: self.api_calls,
            created_at: self.created_at,
            finished_at: self.finished_at,
            duration_ms: self.duration_ms,
        })
    }
}

/// Store a run; false when its routine firing already has one.
#[must_use = "a false answer means the firing already ran"]
async fn insert(
    connection: &mut sqlx::PgConnection,
    run: &NewRun,
    profile: RunProfile,
    status: RunStatus,
    error: Option<&str>,
    keyed: bool,
) -> Result<bool, PgRunError> {
    // Only an admitted run takes its routine firing; a refused one leaves
    // it free to be tried again.
    let firing = run.routine_firing.as_deref().filter(|_| keyed);
    let ended = status.is_terminal();
    let inserted = sqlx::query!(
        "INSERT INTO worker_runs
             (id, worker_id, version, team_id, run_as, trigger, routine_id, depth, profile,
              status, input, truncated, error, finished_at, duration_ms, routine_firing)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
                 CASE WHEN $14 THEN now() END, CASE WHEN $14 THEN 0 END, $15)
         ON CONFLICT (routine_id, routine_firing) WHERE routine_firing IS NOT NULL DO NOTHING",
        run.id,
        run.worker_id,
        run.version,
        run.team_id,
        run.run_as.as_ref(),
        run.trigger.as_ref(),
        run.routine_id,
        i16::from(run.depth),
        profile.as_ref(),
        status.as_ref(),
        run.input,
        run.truncated,
        error,
        ended,
        firing,
    )
    .execute(connection)
    .await?;
    Ok(inserted.rows_affected() == 1)
}

impl WorkerRunRepo for PgRunRepo {
    type Err = PgRunError;
    type KeyLock = PgKeyLock;

    // The lock's transaction holds a connection of its own small pool while
    // the row is found and written through the databases service on the
    // main pool, so waiting upserts never starve the writes.
    async fn lock_key(&self, scope: Uuid, key: &str) -> Result<PgKeyLock, Self::Err> {
        let mut transaction = self.locks.begin().await?;
        // One 64-bit lock per scope and key; a hash collision only makes two
        // different keys wait for each other.
        let name = format!("row-upsert:{scope}:{key}");
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
            name
        )
        .execute(&mut *transaction)
        .await?;
        Ok(PgKeyLock {
            transaction: Some(transaction),
        })
    }

    async fn admit(&self, run: &NewRun, profile: RunProfile) -> Result<Admission, Self::Err> {
        let mut transaction = self.pool.begin().await?;
        // The team's runs (a teamless person's own) are counted and the new
        // one stored under one lock, so two starts never share a last slot.
        let scope = run
            .team_id
            .map_or_else(|| run.run_as.as_ref().to_owned(), |team| team.to_string());
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended('worker_runs:' || $1, 0))",
            scope
        )
        .execute(&mut *transaction)
        .await?;
        let usage = sqlx::query!(
            r#"SELECT
                 COUNT(*) FILTER (WHERE status = 'running') AS "running!",
                 COUNT(*) FILTER (WHERE created_at > now() - interval '1 hour'
                                    AND status NOT IN ('refused', 'skipped', 'busy')) AS "last_hour!",
                 COALESCE(SUM(duration_ms) FILTER (
                     WHERE created_at >= date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC'
                 ), 0)::BIGINT AS "today_ms!",
                 COUNT(*) FILTER (WHERE worker_id = $3 AND created_at > now() - interval '1 hour'
                                    AND status NOT IN ('refused', 'skipped', 'busy')) AS "worker_last_hour!"
               FROM worker_runs
               WHERE created_at >= LEAST(now() - interval '1 hour',
                                         date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC')
                 AND (team_id = $1 OR ($1::UUID IS NULL AND team_id IS NULL AND run_as = $2))"#,
            run.team_id,
            run.run_as.as_ref(),
            run.worker_id,
        )
        .fetch_one(&mut *transaction)
        .await?;
        // The person sees a plain refusal, never the numbers.
        if usage.running >= TEAM_RUNNING {
            // A passing refusal: stored without the routine firing, so the
            // routine may try it again.
            let reason =
                "your team is already running as many workers as it can; try again shortly";
            let _ = insert(
                &mut transaction,
                run,
                profile,
                RunStatus::Busy,
                Some(reason),
                false,
            )
            .await?;
            transaction.commit().await?;
            return Ok(Admission::Busy(reason.to_owned()));
        }
        let refused = if usage.last_hour >= TEAM_RUNS_PER_HOUR
            || usage.today_ms >= TEAM_MINUTES_PER_DAY * 60_000
        {
            Some("your team has run workers as much as it can for now; try again later")
        } else if usage.worker_last_hour >= WORKER_RUNS_PER_HOUR {
            Some("this worker has run as often as it can for now; try again later")
        } else {
            None
        };
        let admission = match refused {
            Some(reason) => {
                let _ = insert(
                    &mut transaction,
                    run,
                    profile,
                    RunStatus::Refused,
                    Some(reason),
                    false,
                )
                .await?;
                Admission::Refused(reason.to_owned())
            }
            None => {
                if insert(
                    &mut transaction,
                    run,
                    profile,
                    RunStatus::Running,
                    None,
                    true,
                )
                .await?
                {
                    Admission::Admitted
                } else {
                    Admission::AlreadyRan
                }
            }
        };
        transaction.commit().await?;
        Ok(admission)
    }

    async fn record_unstarted(
        &self,
        run: &NewRun,
        profile: RunProfile,
        status: RunStatus,
        reason: &str,
    ) -> Result<bool, Self::Err> {
        let mut connection = self.pool.acquire().await?;
        insert(&mut connection, run, profile, status, Some(reason), false).await
    }

    async fn set_charge(&self, run: Uuid, charge: Uuid) -> Result<(), Self::Err> {
        sqlx::query!(
            "UPDATE worker_runs SET charge_id = $2 WHERE id = $1",
            run,
            charge
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn finish(&self, run: Uuid, finished: &Finished) -> Result<bool, Self::Err> {
        let result = sqlx::query!(
            "UPDATE worker_runs
             SET status = $2, result = $3, error = $4, logs = $5,
                 truncated = truncated OR $6, started = $7, duration_ms = $8,
                 finished_at = now(),
                 -- A busy run never started: its routine firing may run again.
                 routine_firing = CASE WHEN $2 = 'busy' THEN NULL ELSE routine_firing END
             WHERE id = $1 AND status = 'running'",
            run,
            finished.status.as_ref(),
            finished.result,
            finished.error,
            finished.logs,
            finished.truncated,
            finished.started,
            finished.duration_ms,
        )
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn mark_metered(&self, run: Uuid) -> Result<(), Self::Err> {
        sqlx::query!(
            "UPDATE worker_runs SET metered_at = now() WHERE id = $1",
            run
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get(&self, run: Uuid) -> Result<Option<WorkerRun>, Self::Err> {
        sqlx::query_as!(
            RunRow,
            "SELECT id, worker_id, version, team_id, run_as, trigger, routine_id, profile, status,
                    input, result, error, logs, truncated, api_calls, created_at, finished_at,
                    duration_ms
             FROM worker_runs WHERE id = $1",
            run
        )
        .fetch_optional(&self.pool)
        .await?
        .map(RunRow::into_run)
        .transpose()
    }

    async fn count_call(&self, run: Uuid, max: i32) -> Result<bool, Self::Err> {
        let counted = sqlx::query!(
            "UPDATE worker_runs SET api_calls = api_calls + 1
             WHERE id = $1 AND status = 'running' AND api_calls < $2",
            run,
            max
        )
        .execute(&self.pool)
        .await?;
        Ok(counted.rows_affected() == 1)
    }

    async fn take_connection_call(
        &self,
        call: &NewConnectionCall,
        run_max: i32,
    ) -> Result<ConnectionSlot, Self::Err> {
        let mut tx = self.pool.begin().await?;
        // Every call of this run takes this row lock first, so the run's
        // count is checked and raised by one call at a time.
        let Some(run) = sqlx::query!(
            "SELECT status, connection_calls FROM worker_runs WHERE id = $1 FOR UPDATE",
            call.run_id
        )
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(ConnectionSlot::NotRunning);
        };
        if run.status != RunStatus::Running.as_ref() {
            return Ok(ConnectionSlot::NotRunning);
        }
        if run.connection_calls >= run_max {
            return Ok(ConnectionSlot::RunLimit);
        }
        // The worker's day, across its runs: an upsert that changes nothing
        // past a limit, so it returns no row and the transaction is dropped.
        // A send counts against the owner's send limit, not the writes.
        let send = i32::from(call.send);
        let write = i32::from(!call.read_only && !call.send);
        let send_limit = sqlx::query_scalar!(
            "SELECT daily_send_limit FROM worker_entities WHERE id = $1",
            call.worker_id
        )
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(WORKER_SENDS_PER_DAY_DEFAULT)
        .min(WORKER_SENDS_PER_DAY_CEILING);
        let day = sqlx::query_scalar!(
            "INSERT INTO worker_connection_days AS d (worker_id, day, calls, writes, sends)
             VALUES ($1, (now() AT TIME ZONE 'UTC')::date, 1, $2, $3)
             ON CONFLICT (worker_id, day) DO UPDATE
                SET calls = d.calls + 1, writes = d.writes + EXCLUDED.writes,
                    sends = d.sends + EXCLUDED.sends
                WHERE d.calls < $4 AND (EXCLUDED.writes = 0 OR d.writes < $5)
                    AND (EXCLUDED.sends = 0 OR d.sends < $6)
             RETURNING d.calls",
            call.worker_id,
            write,
            send,
            WORKER_CONNECTION_CALLS_PER_DAY,
            WORKER_CONNECTION_WRITES_PER_DAY,
            send_limit
        )
        .fetch_optional(&mut *tx)
        .await?;
        if day.is_none() {
            // Say which limit: the sends, when this send found them used.
            let sends_used = call.send
                && sqlx::query_scalar!(
                    "SELECT sends FROM worker_connection_days
                     WHERE worker_id = $1 AND day = (now() AT TIME ZONE 'UTC')::date",
                    call.worker_id
                )
                .fetch_optional(&mut *tx)
                .await?
                .is_some_and(|sends| sends >= send_limit);
            return Ok(if sends_used {
                ConnectionSlot::SendLimit
            } else {
                ConnectionSlot::DayLimit
            });
        }
        sqlx::query!(
            "UPDATE worker_runs SET connection_calls = connection_calls + 1 WHERE id = $1",
            call.run_id
        )
        .execute(&mut *tx)
        .await?;
        let id = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO worker_connection_calls
                (id, run_id, worker_id, run_as, app, action, read_only, outcome)
             VALUES ($1, $2, $3, $4, $5, $6, $7, 'pending')",
            id,
            call.run_id,
            call.worker_id,
            call.run_as,
            call.app,
            call.action,
            call.read_only
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(ConnectionSlot::Taken(id))
    }

    async fn take_crm_write(
        &self,
        run: Uuid,
        worker: Uuid,
        run_max: i32,
    ) -> Result<CrmSlot, Self::Err> {
        let mut tx = self.pool.begin().await?;
        // Every CRM write of this run takes this row lock first, so the
        // run's count is checked and raised by one write at a time.
        let Some(stored) = sqlx::query!(
            "SELECT status, crm_writes FROM worker_runs WHERE id = $1 FOR UPDATE",
            run
        )
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(CrmSlot::NotRunning);
        };
        if stored.status != RunStatus::Running.as_ref() {
            return Ok(CrmSlot::NotRunning);
        }
        if stored.crm_writes >= run_max {
            return Ok(CrmSlot::RunLimit);
        }
        // The worker's day, across its runs: an upsert that changes nothing
        // past the limit, so it returns no row and the transaction is dropped.
        let day = sqlx::query_scalar!(
            "INSERT INTO worker_crm_days AS d (worker_id, day, writes)
             VALUES ($1, (now() AT TIME ZONE 'UTC')::date, 1)
             ON CONFLICT (worker_id, day) DO UPDATE SET writes = d.writes + 1
                WHERE d.writes < $2
             RETURNING d.writes",
            worker,
            WORKER_CRM_WRITES_PER_DAY
        )
        .fetch_optional(&mut *tx)
        .await?;
        if day.is_none() {
            return Ok(CrmSlot::DayLimit);
        }
        sqlx::query!(
            "UPDATE worker_runs SET crm_writes = crm_writes + 1 WHERE id = $1",
            run
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(CrmSlot::Taken)
    }

    async fn finish_connection_call(
        &self,
        id: Uuid,
        outcome: ConnectionOutcome,
    ) -> Result<(), Self::Err> {
        sqlx::query!(
            "UPDATE worker_connection_calls SET outcome = $2, finished_at = now()
             WHERE id = $1 AND outcome = 'pending'",
            id,
            outcome.as_ref()
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn list(
        &self,
        worker: Uuid,
        run_as: Option<&str>,
        limit: i64,
    ) -> Result<Vec<WorkerRun>, Self::Err> {
        sqlx::query_as!(
            RunRow,
            "SELECT id, worker_id, version, team_id, run_as, trigger, routine_id, profile, status,
                    input, result, error, logs, truncated, api_calls, created_at, finished_at,
                    duration_ms
             FROM worker_runs
             WHERE worker_id = $1 AND ($2::TEXT IS NULL OR run_as = $2)
             ORDER BY created_at DESC
             LIMIT $3",
            worker,
            run_as,
            limit
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(RunRow::into_run)
        .collect()
    }

    async fn end_abandoned(&self, before: DateTime<Utc>) -> Result<Vec<Uuid>, Self::Err> {
        Ok(sqlx::query_scalar!(
            "UPDATE worker_runs
             SET status = 'failed', error = 'the run stopped when its server restarted',
                 finished_at = now()
             WHERE status = 'running' AND created_at < $1
             RETURNING id",
            before
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn unsettled(&self) -> Result<Vec<UnsettledRun>, Self::Err> {
        Ok(sqlx::query_as!(
            UnsettledRun,
            "SELECT id, run_as, charge_id AS charge, started FROM worker_runs
             WHERE metered_at IS NULL AND charge_id IS NOT NULL AND status <> 'running'
             LIMIT 500"
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn purge(&self, before: DateTime<Utc>) -> Result<u64, Self::Err> {
        let purged = sqlx::query!(
            "UPDATE worker_runs SET input = NULL, result = NULL, error = NULL, logs = NULL
             WHERE created_at < $1
               AND (input IS NOT NULL OR result IS NOT NULL OR error IS NOT NULL OR logs IS NOT NULL)",
            before
        )
        .execute(&self.pool)
        .await?;
        // Connected-app call records go at the same age; day counts once
        // their day is well past.
        sqlx::query!(
            "DELETE FROM worker_connection_calls WHERE created_at < $1",
            before
        )
        .execute(&self.pool)
        .await?;
        sqlx::query!(
            "DELETE FROM worker_connection_days
             WHERE day < (now() AT TIME ZONE 'UTC')::date - 2"
        )
        .execute(&self.pool)
        .await?;
        sqlx::query!(
            "DELETE FROM worker_crm_days WHERE day < (now() AT TIME ZONE 'UTC')::date - 2"
        )
        .execute(&self.pool)
        .await?;
        Ok(purged.rows_affected())
    }
}
