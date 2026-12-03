//! Mapped import runs (`import_mapped_run`) and their ledger rows.
#![expect(
    clippy::disallowed_methods,
    reason = "runtime queries: the mapped import tables are not in the offline cache"
)]

use std::collections::HashMap;
use std::str::FromStr;
use std::time::Duration;

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::Row;
use sqlx::postgres::PgRow;
use uuid::Uuid;

use super::PgImportRepo;
use crate::domain::models::mapped::{
    MAPPED_RECORD_KIND, MAPPING_INITIATOR, MappedRun, MappedRunStatus, ResourceProgress,
};
use crate::domain::ports::mapped::{
    LedgerState, MappedImportRepo, MappedLedgerRecord, PendingRecord, StartCopy,
};
use crate::domain::ports::{ImportError, Result};

#[cfg(test)]
mod test;

/// After this many adoptions a copy is failed rather than resumed again.
const MAX_ADOPTIONS: i16 = 5;

const COLUMNS: &str = "id, user_id, toolkit, status, plan, estimate, progress, review_id, \
                       root_folder_id, error, updated_at";

fn db_error(error: sqlx::Error) -> ImportError {
    ImportError::from(error)
}

fn seconds(lease: Duration) -> f64 {
    lease.as_secs_f64()
}

fn decode(row: &PgRow) -> Result<MappedRun> {
    let status: String = row.try_get("status").map_err(db_error)?;
    Ok(MappedRun {
        id: row.try_get("id").map_err(db_error)?,
        user_id: row.try_get("user_id").map_err(db_error)?,
        toolkit: row.try_get("toolkit").map_err(db_error)?,
        status: MappedRunStatus::from_str(&status)
            .map_err(|_| anyhow::anyhow!("unknown mapped import status: {status}"))?,
        plan: serde_json::from_value(row.try_get("plan").map_err(db_error)?)?,
        estimate: serde_json::from_value(row.try_get("estimate").map_err(db_error)?)?,
        progress: serde_json::from_value(row.try_get("progress").map_err(db_error)?)?,
        review_id: row.try_get("review_id").map_err(db_error)?,
        root_folder_id: row.try_get("root_folder_id").map_err(db_error)?,
        error: row.try_get("error").map_err(db_error)?,
        updated_at: row
            .try_get::<DateTime<Utc>, _>("updated_at")
            .map_err(db_error)?,
    })
}

/// Take the transaction-scoped locks that serialize starting a copy of
/// `toolkit` with other starts by the person's teammates and with a retry of
/// the person's unconfirmed records: the person's own key, then the team's
/// (the person's again without a team), always in that order.
pub(super) async fn lock_app(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user: &MacroUserIdStr<'static>,
    toolkit: &str,
) -> Result<()> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended($1 || '/mapped-user/' || $2, 0)),
                pg_advisory_xact_lock(hashtextextended(
                    COALESCE((SELECT team_id::text FROM team_user WHERE user_id = $1), $1)
                    || '/mapped/' || $2, 0))",
    )
    .bind(user.as_ref())
    .bind(toolkit)
    .execute(&mut **transaction)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// Whether the plan in `plan` writes the team's CRM.
fn writes_team_crm(plan: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM jsonb_array_elements({plan}->'mapping'->'resources') AS resource
                 WHERE resource->>'target' IN ('company', 'contact', 'deal'))"
    )
}

#[async_trait::async_trait]
impl MappedImportRepo for PgImportRepo {
    #[tracing::instrument(skip_all, fields(run = %run.id), err)]
    async fn insert_proposed(&self, run: &MappedRun) -> Result<()> {
        sqlx::query(
            "INSERT INTO import_mapped_run (id, user_id, toolkit, status, plan, estimate, progress)
             VALUES ($1, $2, $3, 'proposed', $4, $5, $6)",
        )
        .bind(run.id)
        .bind(&run.user_id)
        .bind(&run.toolkit)
        .bind(serde_json::to_value(&run.plan)?)
        .bind(serde_json::to_value(&run.estimate)?)
        .bind(serde_json::to_value(&run.progress)?)
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(())
    }

    #[tracing::instrument(skip(self), err)]
    async fn get(&self, user: &MacroUserIdStr<'static>, id: Uuid) -> Result<Option<MappedRun>> {
        sqlx::query(&format!(
            "SELECT {COLUMNS} FROM import_mapped_run WHERE id = $1 AND user_id = $2"
        ))
        .bind(id)
        .bind(user.as_ref())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?
        .as_ref()
        .map(decode)
        .transpose()
    }

    #[tracing::instrument(skip(self), err)]
    async fn attach_review(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        review_id: Uuid,
    ) -> Result<bool> {
        let updated = sqlx::query(
            "UPDATE import_mapped_run SET review_id = $3, updated_at = NOW()
             WHERE id = $1 AND user_id = $2 AND status = 'proposed'
               AND (review_id IS NULL OR review_id = $3)",
        )
        .bind(id)
        .bind(user.as_ref())
        .bind(review_id)
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(updated.rows_affected() == 1)
    }

    #[tracing::instrument(skip(self), err)]
    async fn start_copy(
        &self,
        user: &MacroUserIdStr<'static>,
        id: Uuid,
        review_id: Uuid,
        owner: Uuid,
        lease: Duration,
    ) -> Result<StartCopy> {
        let mut transaction = self.pool.begin().await.map_err(db_error)?;
        let toolkit: Option<String> = sqlx::query_scalar(
            "SELECT toolkit FROM import_mapped_run WHERE id = $1 AND user_id = $2",
        )
        .bind(id)
        .bind(user.as_ref())
        .fetch_optional(&mut *transaction)
        .await
        .map_err(db_error)?;
        let Some(toolkit) = toolkit else {
            return Ok(StartCopy::NotProposed);
        };
        // Teammates starting copies of the same app, and a retry of the
        // person's unconfirmed records, take turns here.
        lock_app(&mut transaction, user, &toolkit).await?;
        // A team CRM import does not start while a teammate's of the same
        // app copies: without the vendor's own account id, their records
        // cannot be told apart from ours, and both would write them.
        let teammate = sqlx::query(&format!(
            "SELECT 1 FROM import_mapped_run AS run, import_mapped_run AS other
             WHERE run.id = $1 AND run.user_id = $2
               AND other.toolkit = run.toolkit AND other.status = 'copying'
               AND other.user_id <> run.user_id
               AND other.user_id IN (
                   SELECT user_id FROM team_user
                   WHERE team_id = (SELECT team_id FROM team_user WHERE user_id = $2))
               AND {run_team} AND {other_team}
             LIMIT 1",
            run_team = writes_team_crm("run.plan"),
            other_team = writes_team_crm("other.plan"),
        ))
        .bind(id)
        .bind(user.as_ref())
        .fetch_optional(&mut *transaction)
        .await;
        let teammate = match teammate {
            Ok(found) => found,
            Err(error) => return Err(db_error(error)),
        };
        if teammate.is_some() {
            return Ok(StartCopy::TeammateCopying);
        }
        let updated = sqlx::query(
            "UPDATE import_mapped_run
             SET status = 'copying', lease_owner = $4,
                 lease_expires_at = NOW() + make_interval(secs => $5), updated_at = NOW()
             WHERE id = $1 AND user_id = $2 AND status = 'proposed' AND review_id = $3",
        )
        .bind(id)
        .bind(user.as_ref())
        .bind(review_id)
        .bind(owner)
        .bind(seconds(lease))
        .execute(&mut *transaction)
        .await;
        let started = match updated {
            Ok(done) if done.rows_affected() == 1 => StartCopy::Started,
            Ok(_) => StartCopy::NotProposed,
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Ok(StartCopy::Busy);
            }
            Err(error) => return Err(db_error(error)),
        };
        transaction.commit().await.map_err(db_error)?;
        Ok(started)
    }

    #[tracing::instrument(skip(self, progress, records), fields(records = records.len()), err)]
    async fn save_progress(
        &self,
        id: Uuid,
        owner: Uuid,
        lease: Duration,
        progress: &[ResourceProgress],
        root_folder_id: Option<Uuid>,
        records: &[MappedLedgerRecord],
    ) -> Result<bool> {
        let mut transaction = self.pool.begin().await.map_err(db_error)?;
        let held = sqlx::query(
            "UPDATE import_mapped_run
             SET progress = $3, root_folder_id = COALESCE($4, root_folder_id),
                 lease_expires_at = NOW() + make_interval(secs => $5), updated_at = NOW()
             WHERE id = $1 AND lease_owner = $2 AND status = 'copying'
             RETURNING user_id, toolkit",
        )
        .bind(id)
        .bind(owner)
        .bind(serde_json::to_value(progress)?)
        .bind(root_folder_id)
        .bind(seconds(lease))
        .fetch_optional(&mut *transaction)
        .await
        .map_err(db_error)?;
        let Some(held) = held else {
            return Ok(false);
        };
        if !records.is_empty() {
            let user_id: String = held.try_get("user_id").map_err(db_error)?;
            let toolkit: String = held.try_get("toolkit").map_err(db_error)?;
            let foreign_ids: Vec<&str> = records.iter().map(|r| r.foreign_id.as_str()).collect();
            let entity_ids: Vec<&str> = records.iter().map(|r| r.entity_id.as_str()).collect();
            let entity_types: Vec<&str> = records.iter().map(|r| r.entity_type.as_str()).collect();
            let labels: Vec<&str> = records.iter().map(|r| r.label.as_str()).collect();
            let accounts: Vec<Option<&str>> =
                records.iter().map(|r| r.team_account.as_deref()).collect();
            // A key recorded already (a page read again after a crash) keeps
            // its first copy; a pending one becomes this copy. A person is on
            // at most one team (`team_user_user_id_unique`), so the team
            // subquery has one answer, the team the rest of the import
            // writes under; a second would fail the save, never pick one.
            sqlx::query(
                "INSERT INTO import_entity
                    (user_id, team_id, source, kind, foreign_id, status, initiator, metadata,
                     entity_id, entity_type)
                 SELECT $1,
                        CASE WHEN record.account IS NOT NULL
                            THEN (SELECT team_id FROM team_user WHERE user_id = $1)
                        END,
                        'composio:' || $2, $3, record.foreign_id, 'imported', $4,
                        jsonb_strip_nulls(jsonb_build_object(
                            'label', record.label, 'account', record.account)),
                        record.entity_id, record.entity_type
                 FROM UNNEST($5::text[], $6::text[], $7::text[], $8::text[], $9::text[])
                      AS record (foreign_id, entity_id, entity_type, label, account)
                 ON CONFLICT (user_id, source, foreign_id) DO UPDATE
                 SET status = 'imported', entity_id = EXCLUDED.entity_id,
                     entity_type = EXCLUDED.entity_type, team_id = EXCLUDED.team_id,
                     metadata = EXCLUDED.metadata,
                     updated_at = NOW()
                 WHERE import_entity.status = 'importing'",
            )
            .bind(&user_id)
            .bind(&toolkit)
            .bind(MAPPED_RECORD_KIND)
            .bind(MAPPING_INITIATOR)
            .bind(&foreign_ids)
            .bind(&entity_ids)
            .bind(&entity_types)
            .bind(&labels)
            .bind(&accounts)
            .execute(&mut *transaction)
            .await
            .map_err(db_error)?;
        }
        transaction.commit().await.map_err(db_error)?;
        Ok(true)
    }

    #[tracing::instrument(skip(self), err)]
    async fn renew_lease(&self, id: Uuid, owner: Uuid, lease: Duration) -> Result<bool> {
        let renewed = sqlx::query(
            "UPDATE import_mapped_run
             SET lease_expires_at = NOW() + make_interval(secs => $3), updated_at = NOW()
             WHERE id = $1 AND lease_owner = $2 AND status = 'copying'",
        )
        .bind(id)
        .bind(owner)
        .bind(seconds(lease))
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(renewed.rows_affected() == 1)
    }

    #[tracing::instrument(skip(self, error), err)]
    async fn finish(
        &self,
        id: Uuid,
        owner: Uuid,
        status: MappedRunStatus,
        error: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE import_mapped_run
             SET status = $3, error = $4, lease_owner = NULL, lease_expires_at = NULL,
                 updated_at = NOW()
             WHERE id = $1 AND lease_owner = $2 AND status = 'copying'",
        )
        .bind(id)
        .bind(owner)
        .bind(status.as_ref())
        .bind(error)
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(())
    }

    #[tracing::instrument(skip(self), err)]
    async fn cancel(&self, user: &MacroUserIdStr<'static>, id: Uuid) -> Result<bool> {
        let updated = sqlx::query(
            "UPDATE import_mapped_run
             SET status = 'dismissed', lease_owner = NULL, lease_expires_at = NULL,
                 updated_at = NOW()
             WHERE id = $1 AND user_id = $2 AND status IN ('proposed', 'copying')",
        )
        .bind(id)
        .bind(user.as_ref())
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(updated.rows_affected() == 1)
    }

    #[tracing::instrument(skip(self), err)]
    async fn adopt_stalled(
        &self,
        owner: Uuid,
        lease: Duration,
        user: Option<&MacroUserIdStr<'static>>,
        limit: i64,
    ) -> Result<Vec<MappedRun>> {
        let rows = sqlx::query(&format!(
            "WITH stalled AS (
                SELECT id FROM import_mapped_run
                WHERE status = 'copying' AND lease_expires_at < NOW()
                  AND ($3::text IS NULL OR user_id = $3)
                ORDER BY lease_expires_at
                LIMIT $4
                FOR UPDATE SKIP LOCKED
             )
             UPDATE import_mapped_run AS run
             SET adoptions = run.adoptions + 1,
                 status = CASE WHEN run.adoptions + 1 > $5 THEN 'failed' ELSE 'copying' END,
                 error = CASE WHEN run.adoptions + 1 > $5
                     THEN 'The import stopped too many times. Run it again to continue.'
                     ELSE run.error END,
                 lease_owner = CASE WHEN run.adoptions + 1 > $5 THEN NULL ELSE $1 END,
                 lease_expires_at = CASE WHEN run.adoptions + 1 > $5 THEN NULL
                     ELSE NOW() + make_interval(secs => $2) END,
                 updated_at = NOW()
             FROM stalled
             WHERE run.id = stalled.id
             RETURNING {}",
            COLUMNS
                .split(", ")
                .map(|column| format!("run.{}", column.trim()))
                .collect::<Vec<_>>()
                .join(", ")
        ))
        .bind(owner)
        .bind(seconds(lease))
        .bind(user.map(|user| user.as_ref().to_owned()))
        .bind(limit)
        .bind(MAX_ADOPTIONS)
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        let runs = rows.iter().map(decode).collect::<Result<Vec<_>>>()?;
        Ok(runs
            .into_iter()
            .filter(|run| run.status == MappedRunStatus::Copying)
            .collect())
    }

    #[tracing::instrument(skip(self, foreign_ids), fields(asked = foreign_ids.len()), err)]
    async fn imported(
        &self,
        user: &MacroUserIdStr<'static>,
        source: &str,
        foreign_ids: &[String],
        team_account: Option<&str>,
    ) -> Result<HashMap<String, LedgerState>> {
        if foreign_ids.is_empty() {
            return Ok(HashMap::new());
        }
        // Own rows first, so an own copy wins over a teammate's.
        let rows = sqlx::query(
            "SELECT foreign_id, entity_id, status, user_id = $1 AS own FROM import_entity
             WHERE source = $2 AND foreign_id = ANY($3)
               AND (
                   (user_id = $1 AND status IN ('imported', 'importing'))
                   OR ($4::text IS NOT NULL AND status IN ('imported', 'importing')
                       AND team_id IS NOT NULL
                       AND team_id = (SELECT team_id FROM team_user WHERE user_id = $1)
                       AND metadata->>'account' = $4)
               )
             ORDER BY (user_id = $1) ASC",
        )
        .bind(user.as_ref())
        .bind(source)
        .bind(foreign_ids)
        .bind(team_account)
        .fetch_all(&self.pool)
        .await
        .map_err(db_error)?;
        let mut known = HashMap::new();
        for row in &rows {
            let foreign_id: String = row.try_get("foreign_id").map_err(db_error)?;
            let entity_id: Option<String> = row.try_get("entity_id").map_err(db_error)?;
            let status: String = row.try_get("status").map_err(db_error)?;
            let own = row.try_get::<bool, _>("own").map_err(db_error)?;
            let state = match (status.as_str(), entity_id, own) {
                ("imported", Some(entity_id), _) => LedgerState::Imported(entity_id),
                (_, _, true) => LedgerState::Pending,
                (_, _, false) => LedgerState::HeldByTeammate,
            };
            known.insert(foreign_id, state);
        }
        Ok(known)
    }

    #[tracing::instrument(skip(self, records), fields(records = records.len()), err)]
    async fn mark_pending(&self, id: Uuid, owner: Uuid, records: &[PendingRecord]) -> Result<bool> {
        let mut transaction = self.pool.begin().await.map_err(db_error)?;
        let held = sqlx::query(
            "SELECT user_id, toolkit FROM import_mapped_run
             WHERE id = $1 AND lease_owner = $2 AND status = 'copying'
             FOR UPDATE",
        )
        .bind(id)
        .bind(owner)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(db_error)?;
        let Some(held) = held else {
            return Ok(false);
        };
        let user_id: String = held.try_get("user_id").map_err(db_error)?;
        let toolkit: String = held.try_get("toolkit").map_err(db_error)?;
        let foreign_ids: Vec<&str> = records.iter().map(|r| r.foreign_id.as_str()).collect();
        let labels: Vec<&str> = records.iter().map(|r| r.label.as_str()).collect();
        let accounts: Vec<Option<&str>> =
            records.iter().map(|r| r.team_account.as_deref()).collect();
        sqlx::query(
            "INSERT INTO import_entity
                (user_id, team_id, source, kind, foreign_id, status, initiator, metadata)
             SELECT $1,
                    CASE WHEN record.account IS NOT NULL
                        THEN (SELECT team_id FROM team_user WHERE user_id = $1)
                    END,
                    'composio:' || $2, $3, record.foreign_id, 'importing', $4,
                    jsonb_strip_nulls(jsonb_build_object(
                        'label', record.label, 'account', record.account))
             FROM UNNEST($5::text[], $6::text[], $7::text[]) AS record (foreign_id, label, account)
             ON CONFLICT (user_id, source, foreign_id) DO NOTHING",
        )
        .bind(&user_id)
        .bind(&toolkit)
        .bind(MAPPED_RECORD_KIND)
        .bind(MAPPING_INITIATOR)
        .bind(&foreign_ids)
        .bind(&labels)
        .bind(&accounts)
        .execute(&mut *transaction)
        .await
        .map_err(db_error)?;
        transaction.commit().await.map_err(db_error)?;
        Ok(true)
    }

    #[tracing::instrument(skip(self, foreign_ids), fields(records = foreign_ids.len()), err)]
    async fn release_pending(&self, id: Uuid, owner: Uuid, foreign_ids: &[String]) -> Result<()> {
        sqlx::query(
            "DELETE FROM import_entity AS entity
             USING import_mapped_run AS run
             WHERE run.id = $1 AND run.lease_owner = $2 AND run.status = 'copying'
               AND entity.user_id = run.user_id
               AND entity.source = 'composio:' || run.toolkit
               AND entity.status = 'importing'
               AND entity.foreign_id = ANY($3)",
        )
        .bind(id)
        .bind(owner)
        .bind(foreign_ids)
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(())
    }

    #[tracing::instrument(skip(self), err)]
    async fn release_unconfirmed(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
    ) -> Result<Option<u64>> {
        let mut transaction = self.pool.begin().await.map_err(db_error)?;
        // A copy starts under the same locks, so none can start between the
        // check below and the delete (no row lock covers a run not yet
        // copying).
        lock_app(&mut transaction, user, toolkit).await?;
        let copying = sqlx::query(
            "SELECT id FROM import_mapped_run
             WHERE user_id = $1 AND toolkit = $2 AND status = 'copying'
             FOR UPDATE",
        )
        .bind(user.as_ref())
        .bind(toolkit)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(db_error)?;
        if copying.is_some() {
            return Ok(None);
        }
        let released = sqlx::query(
            "DELETE FROM import_entity
             WHERE user_id = $1 AND source = 'composio:' || $2 AND status = 'importing'",
        )
        .bind(user.as_ref())
        .bind(toolkit)
        .execute(&mut *transaction)
        .await
        .map_err(db_error)?;
        transaction.commit().await.map_err(db_error)?;
        Ok(Some(released.rows_affected()))
    }

    #[tracing::instrument(skip(self), err)]
    async fn reserve_call(
        &self,
        user: &MacroUserIdStr<'static>,
        toolkit: &str,
        cap: u64,
        run: Option<Uuid>,
        limits: crate::domain::models::calls::CallLimits,
    ) -> Result<crate::domain::models::calls::ImportCall> {
        use crate::domain::models::calls::ImportCall;
        // One statement; every part reads the rows as they were before the
        // call. The call goes only when the organization has spend left
        // today (`org_room`), free spend left when it never bought credits
        // (`free_room`, as for every import call), and, for a copy, the run is
        // under its ceiling (`run_room`); then it is counted against the
        // connection's daily calls (`counted`) and added to each spend.
        let (counted, org_room, free_room, run_room): (bool, bool, bool, bool) = sqlx::query_as(
            "WITH account AS (
                 SELECT COALESCE(
                     (SELECT team_id::text FROM team_user WHERE user_id = $1 LIMIT 1),
                     $1
                 ) AS account
             ), org_room AS (
                 SELECT 1 WHERE COALESCE((
                     SELECT spent_micros FROM import_org_spend_daily
                     WHERE day = (NOW() AT TIME ZONE 'utc')::date
                       AND account = (SELECT account FROM account)
                 ), 0) < $4
             ), known AS (
                 SELECT 1 FROM import_purchased_accounts
                 WHERE account = (SELECT account FROM account)
             ), remembered AS (
                 INSERT INTO import_purchased_accounts (account)
                 SELECT account FROM account
                 WHERE $8 AND NOT EXISTS (SELECT 1 FROM known)
                 ON CONFLICT (account) DO NOTHING
                 RETURNING 1
             ), free AS (
                 SELECT $7::bigint AS cap
                 WHERE $7::bigint IS NOT NULL AND NOT $8
                   AND NOT EXISTS (SELECT 1 FROM known)
             ), free_room AS (
                 -- An organization that never bought credits imports only
                 -- within its free allowance, and not at all once all imports
                 -- together passed today's spend (a hard stop for it; a paid
                 -- one is only alerted).
                 SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM free) OR (COALESCE((
                     SELECT spent_micros FROM import_free_spend
                     WHERE account = (SELECT account FROM account)
                 ), 0) < (SELECT cap FROM free) AND NOT EXISTS (
                     SELECT 1 FROM import_all_orgs_trips
                     WHERE day = (NOW() AT TIME ZONE 'utc')::date
                 ))
             ), run_room AS (
                 SELECT 1 WHERE $6::uuid IS NULL OR COALESCE((
                     SELECT spent_micros FROM import_mapped_run WHERE id = $6::uuid
                 ), 0) < $9
             ), counted AS (
                 INSERT INTO import_calls_daily (day, user_id, toolkit, calls, spent_micros)
                 SELECT (NOW() AT TIME ZONE 'utc')::date, $1, $2, 1, $5
                 WHERE EXISTS (SELECT 1 FROM org_room)
                   AND EXISTS (SELECT 1 FROM free_room)
                   AND EXISTS (SELECT 1 FROM run_room)
                 ON CONFLICT (day, user_id, toolkit) DO UPDATE
                 SET calls = import_calls_daily.calls + 1,
                     spent_micros = import_calls_daily.spent_micros + $5
                 WHERE import_calls_daily.calls < $3
                 RETURNING calls
             ), org AS (
                 INSERT INTO import_org_spend_daily (day, account, spent_micros)
                 SELECT (NOW() AT TIME ZONE 'utc')::date, (SELECT account FROM account), $5
                 WHERE EXISTS (SELECT 1 FROM counted)
                 ON CONFLICT (day, account) DO UPDATE
                 SET spent_micros = import_org_spend_daily.spent_micros + $5
                 RETURNING 1
             ), free_used AS (
                 INSERT INTO import_free_spend (account, spent_micros)
                 SELECT (SELECT account FROM account), $5
                 WHERE EXISTS (SELECT 1 FROM free) AND EXISTS (SELECT 1 FROM counted)
                 ON CONFLICT (account) DO UPDATE
                 SET spent_micros = import_free_spend.spent_micros + $5
                 RETURNING 1
             ), run_spent AS (
                 UPDATE import_mapped_run SET spent_micros = spent_micros + $5
                 WHERE id = $6::uuid AND EXISTS (SELECT 1 FROM counted)
                 RETURNING 1
             )
             SELECT EXISTS (SELECT 1 FROM counted),
                    EXISTS (SELECT 1 FROM org_room),
                    EXISTS (SELECT 1 FROM free_room),
                    EXISTS (SELECT 1 FROM run_room)",
        )
        .bind(user.as_ref())
        .bind(toolkit)
        .bind(i64::try_from(cap).unwrap_or(i64::MAX))
        .bind(i64::try_from(limits.org_per_day).unwrap_or(i64::MAX))
        .bind(i64::try_from(limits.price).unwrap_or(i64::MAX))
        .bind(run)
        .bind(
            limits
                .free
                .map(|free| i64::try_from(free).unwrap_or(i64::MAX)),
        )
        .bind(limits.purchased)
        .bind(i64::try_from(limits.run_ceiling).unwrap_or(i64::MAX))
        .fetch_one(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(if counted {
            ImportCall::Allowed
        } else if !free_room {
            ImportCall::FreeAllowanceUsed
        } else if !org_room {
            ImportCall::OrgCapReached
        } else if !run_room {
            ImportCall::CeilingReached
        } else {
            ImportCall::DailyCapReached
        })
    }
}
