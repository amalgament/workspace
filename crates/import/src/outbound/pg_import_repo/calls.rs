//! Import calls, starts and spend in micro-dollars (`import_calls_daily`,
//! `import_run.spent_micros`, `import_org_spend_daily`, `import_free_spend`)
//! and the internal limits that tripped (`import_limit_trips`,
//! `import_all_orgs_trips`).
#![expect(
    clippy::disallowed_methods,
    reason = "runtime queries: the import call counts are not in the offline cache"
)]

#[cfg(test)]
mod test;

use macro_user_id::user_id::MacroUserIdStr;

use super::{PgImportRepo, run_status_strings};
use std::str::FromStr;

use crate::domain::models::calls::{
    CALL_CEILING_REACHED, CallLimits, FREE_IMPORTS_USED, ImportCall, LimitKind, LimitTrip,
    ORG_CALLS_USED, RunStart, TripBy,
};
use crate::domain::models::{ImportSource, RunStatus};
use crate::domain::ports::{ImportCalls, Result};

/// Run statuses a run makes calls in: planning and writing.
const ACTIVE: [&str; 2] = ["running", "importing"];

/// The account a person's import calls count against: their team, or the
/// person when they have no team. `$1` is the person. A staff support seat
/// (`amalgament_staff_seat`) counts against itself, never the client's team:
/// support never spends the client's allowances.
const ACCOUNT: &str = "COALESCE(
    (SELECT team_id::text FROM team_user WHERE user_id = $1
       AND NOT EXISTS (SELECT 1 FROM amalgament_staff_seat WHERE macro_user_id = $1)
     LIMIT 1),
    $1
)";

fn as_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl PgImportRepo {
    /// Start the run and count the start in one transaction, so a run that
    /// does not start uses no start and a start over the cap starts nothing.
    pub(super) async fn start_capped(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        from: &[RunStatus],
        starts_per_day: u64,
    ) -> Result<RunStart> {
        let mut transaction = self.pool.begin().await?;
        let started = sqlx::query(
            "INSERT INTO import_run (user_id, source, status, plan_id)
             VALUES ($1, $2, 'running', $4)
             ON CONFLICT (user_id, source) DO UPDATE
             SET status = 'running', error = NULL, updated_at = NOW(),
                 scanned_pages = NULL, scanned_data_sources = NULL,
                 lease_owner = NULL, lease_expires_at = NULL, adoptions = 0,
                 review_session_id = NULL, review_id = NULL, spent_micros = 0,
                 plan_id = $4
             WHERE import_run.status::text = ANY($3::text[])",
        )
        .bind(user.as_ref())
        .bind(source.as_ref())
        .bind(run_status_strings(from))
        .bind(uuid::Uuid::now_v7())
        .execute(&mut *transaction)
        .await?;
        if started.rows_affected() == 0 {
            return Ok(RunStart::Busy);
        }
        let counted = sqlx::query(
            "INSERT INTO import_calls_daily (day, user_id, toolkit, starts)
             VALUES ((NOW() AT TIME ZONE 'utc')::date, $1, $2, 1)
             ON CONFLICT (day, user_id, toolkit) DO UPDATE
             SET starts = import_calls_daily.starts + 1
             WHERE import_calls_daily.starts < $3
             RETURNING starts",
        )
        .bind(user.as_ref())
        .bind(source.as_ref())
        .bind(as_i64(starts_per_day))
        .fetch_optional(&mut *transaction)
        .await?;
        if counted.is_none() {
            // Dropping the transaction rolls the start back.
            drop(transaction);
            self.record_trip(user, source, LimitKind::Starts).await;
            return Ok(RunStart::StartsUsed);
        }
        transaction.commit().await?;
        Ok(RunStart::Started)
    }

    /// Record, once a day, that all imports across every organization spent
    /// more than `threshold` micro-dollars today, and log it at error level.
    pub(super) async fn all_orgs_check(&self, threshold: u64) -> Result<()> {
        let tripped: Option<(i64, i64)> = sqlx::query_as(
            "WITH total AS (
                 SELECT COALESCE(SUM(calls), 0)::bigint AS calls,
                        COALESCE(SUM(spent_micros), 0)::bigint AS spent_micros
                 FROM import_calls_daily
                 WHERE day = (NOW() AT TIME ZONE 'utc')::date
             )
             INSERT INTO import_all_orgs_trips (day, calls, spent_micros)
             SELECT (NOW() AT TIME ZONE 'utc')::date, calls, spent_micros FROM total
             WHERE spent_micros > $1
             ON CONFLICT (day) DO NOTHING
             RETURNING calls, spent_micros",
        )
        .bind(as_i64(threshold))
        .fetch_optional(&self.pool)
        .await?;
        if let Some((calls, spent_micros)) = tripped {
            tracing::error!(
                event = "import.limit_tripped",
                limit = LimitKind::AllOrgsDay.as_ref(),
                calls,
                spent_micros,
                "all imports together passed today's spend"
            );
        }
        Ok(())
    }

    /// Record each level (50%, 80%) of `per_month` this UTC month's
    /// Composio-managed app calls passed, once, and log it at error level.
    /// The month's calls are every Composio proxy call (imports, inbox
    /// polling: `composio_proxy_usage_daily`) plus every admitted outside
    /// action (`amalgament_agent_action_day.outside_calls`). A native tool
    /// that sends through the mail proxy is in both, so the count runs high,
    /// never low.
    pub(super) async fn managed_calls_check(&self, per_month: u64) -> Result<()> {
        let tripped: Vec<(i16, i64)> = sqlx::query_as(
            "WITH month AS (
                 SELECT date_trunc('month', NOW() AT TIME ZONE 'utc')::date AS start
             ), total AS (
                 SELECT
                     COALESCE((SELECT SUM(calls) FROM composio_proxy_usage_daily
                               WHERE day >= (SELECT start FROM month)), 0)
                   + COALESCE((SELECT SUM(outside_calls) FROM amalgament_agent_action_day
                               WHERE day >= (SELECT start FROM month)), 0) AS calls
             )
             INSERT INTO composio_managed_call_alerts (month, level, calls)
             SELECT (SELECT start FROM month), level, (SELECT calls FROM total)::bigint
             FROM (VALUES (50::smallint), (80::smallint)) AS levels (level)
             WHERE (SELECT calls FROM total) * 100 >= $1::bigint * level
             ON CONFLICT (month, level) DO NOTHING
             RETURNING level, calls",
        )
        .bind(as_i64(per_month))
        .fetch_all(&self.pool)
        .await?;
        for (level, calls) in tripped {
            tracing::error!(
                event = "import.limit_tripped",
                limit = if level == 50 {
                    "managed_calls_50"
                } else {
                    "managed_calls_80"
                },
                calls,
                per_month,
                "this month's Composio-managed app calls passed a level"
            );
        }
        Ok(())
    }

    /// Tripped limits not yet sent to us, oldest first.
    pub(super) async fn unalerted_trips(&self, limit: u32) -> Result<Vec<LimitTrip>> {
        let rows: Vec<(
            chrono::NaiveDate,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i64>,
        )> = sqlx::query_as(
            "SELECT day, kind, user_id, account, source, calls FROM (
                     SELECT day, kind, user_id, account, source, NULL::bigint AS calls, tripped_at
                       FROM import_limit_trips WHERE alerted_at IS NULL
                     UNION ALL
                     SELECT day, 'all_orgs_day', NULL, NULL, NULL, calls, tripped_at
                       FROM import_all_orgs_trips WHERE alerted_at IS NULL
                     UNION ALL
                     SELECT month, CASE level WHEN 50 THEN 'managed_calls_50' ELSE 'managed_calls_80' END,
                            NULL, NULL, NULL, calls, tripped_at
                       FROM composio_managed_call_alerts WHERE alerted_at IS NULL
                 ) AS trips
                 ORDER BY tripped_at
                 LIMIT $1",
        )
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(day, kind, user, account, source, calls)| {
                let kind = match kind.as_str() {
                    "starts" => LimitKind::Starts,
                    "run_ceiling" => LimitKind::RunCeiling,
                    "outside_runs" => LimitKind::OutsideRuns,
                    "org_day" => LimitKind::OrgDay,
                    "all_orgs_day" => LimitKind::AllOrgsDay,
                    "managed_calls_50" => LimitKind::ManagedCalls50,
                    "managed_calls_80" => LimitKind::ManagedCalls80,
                    other => {
                        tracing::warn!(kind = other, "an unknown import limit trip");
                        return None;
                    }
                };
                let by = match (user, account, source) {
                    (Some(user), Some(account), Some(source)) => Some(TripBy {
                        user,
                        account,
                        source: ImportSource::from_str(&source).ok()?,
                    }),
                    _ => None,
                };
                Some(LimitTrip {
                    day,
                    kind,
                    by,
                    calls: calls.and_then(|calls| u64::try_from(calls).ok()),
                })
            })
            .collect())
    }

    /// Mark `trip` as sent to us.
    pub(super) async fn mark_alerted(&self, trip: &LimitTrip) -> Result<()> {
        match &trip.by {
            Some(by) => {
                sqlx::query(
                    "UPDATE import_limit_trips SET alerted_at = NOW()
                     WHERE day = $1 AND account = $2 AND source = $3 AND kind = $4",
                )
                .bind(trip.day)
                .bind(&by.account)
                .bind(by.source.as_ref())
                .bind(trip.kind.as_ref())
                .execute(&self.pool)
                .await?;
            }
            None => match trip.kind {
                LimitKind::ManagedCalls50 | LimitKind::ManagedCalls80 => {
                    sqlx::query(
                        "UPDATE composio_managed_call_alerts SET alerted_at = NOW()
                         WHERE month = $1 AND level = $2",
                    )
                    .bind(trip.day)
                    .bind(if trip.kind == LimitKind::ManagedCalls50 {
                        50_i16
                    } else {
                        80_i16
                    })
                    .execute(&self.pool)
                    .await?;
                }
                _ => {
                    sqlx::query(
                        "UPDATE import_all_orgs_trips SET alerted_at = NOW() WHERE day = $1",
                    )
                    .bind(trip.day)
                    .execute(&self.pool)
                    .await?;
                }
            },
        }
        Ok(())
    }

    /// Keep an internal limit that tripped, once per day, account, app and
    /// limit, and log it at error level the first time. Best effort: a trip
    /// that cannot be recorded is logged and the refusal stands.
    async fn record_trip(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        kind: LimitKind,
    ) {
        let recorded = sqlx::query_scalar::<_, String>(&format!(
            "INSERT INTO import_limit_trips (day, account, source, kind, user_id)
             VALUES ((NOW() AT TIME ZONE 'utc')::date, {ACCOUNT}, $2, $3, $1)
             ON CONFLICT (day, account, source, kind) DO NOTHING
             RETURNING account"
        ))
        .bind(user.as_ref())
        .bind(source.as_ref())
        .bind(kind.as_ref())
        .fetch_optional(&self.pool)
        .await;
        match recorded {
            Ok(Some(account)) => tracing::error!(
                event = "import.limit_tripped",
                limit = kind.as_ref(),
                source = source.as_ref(),
                %account,
                "an internal import limit tripped"
            ),
            Ok(None) => {}
            Err(error) => tracing::error!(
                event = "import.limit_tripped",
                limit = kind.as_ref(),
                source = source.as_ref(),
                error = ?error,
                "an internal import limit tripped and could not be recorded"
            ),
        }
    }
}

impl ImportCalls for PgImportRepo {
    #[tracing::instrument(skip(self), fields(source = source.as_ref()), err)]
    async fn count_call(
        &self,
        user: &MacroUserIdStr<'static>,
        source: ImportSource,
        limits: CallLimits,
    ) -> Result<ImportCall> {
        // One statement; every part reads the rows as they were before the
        // call, and each counter adds the call's price ($12, micro-dollars).
        // `room` says the organization (the team, or the person with no team)
        // has spend left today and, when it never bought credits, free spend
        // left; only then may `counted` take the call into an active run under
        // its ceiling, or `outside` count it toward the person's daily spend
        // outside runs. `stopped` fails an active run
        // already at its ceiling (rechecked on the row a concurrent call left,
        // so a race at the ceiling fails the run too), `held` fails an active
        // run the organization's day or free allowance refuses, and `spent`
        // says the run is at its ceiling, active or not. A call is added to
        // the organization's counts only when it was let through, so one
        // person's refused calls never use up the team's. Exactly one of the
        // two per-person inserts can apply. An organization the platform says
        // bought credits is remembered (`remembered`), and one remembered
        // (`known`) has no free allowance even while the platform cannot be
        // asked.
        let (counted, outside, at_ceiling, active, org_room, free_room): (
            bool,
            bool,
            bool,
            bool,
            bool,
            bool,
        ) = sqlx::query_as(&format!(
            "WITH account AS (
                 SELECT {ACCOUNT} AS account
             ), org_room AS (
                 SELECT 1 WHERE COALESCE((
                     SELECT spent_micros FROM import_org_spend_daily
                     WHERE day = (NOW() AT TIME ZONE 'utc')::date
                       AND account = (SELECT account FROM account)
                 ), 0) < $7
             ), known AS (
                 SELECT 1 FROM import_purchased_accounts
                 WHERE account = (SELECT account FROM account)
             ), remembered AS (
                 INSERT INTO import_purchased_accounts (account)
                 SELECT account FROM account
                 WHERE $11 AND NOT EXISTS (SELECT 1 FROM known)
                 ON CONFLICT (account) DO NOTHING
                 RETURNING 1
             ), free AS (
                 SELECT $8::bigint AS cap
                 WHERE $8::bigint IS NOT NULL AND NOT $11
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
             ), room AS (
                 SELECT 1 WHERE EXISTS (SELECT 1 FROM org_room)
                    AND EXISTS (SELECT 1 FROM free_room)
             ), active AS (
                 SELECT 1 FROM import_run
                 WHERE user_id = $1 AND source = $2 AND status::text = ANY($4::text[])
             ), counted AS (
                 UPDATE import_run SET spent_micros = spent_micros + $12
                 WHERE user_id = $1 AND source = $2
                   AND status::text = ANY($4::text[]) AND spent_micros < $3
                   AND EXISTS (SELECT 1 FROM room)
                 RETURNING 1
             ), stopped AS (
                 UPDATE import_run
                 SET status = 'failed', error = $5, updated_at = NOW()
                 WHERE user_id = $1 AND source = $2
                   AND status::text = ANY($4::text[]) AND spent_micros >= $3
                 RETURNING 1
             ), held AS (
                 UPDATE import_run
                 SET status = 'failed', updated_at = NOW(),
                     error = CASE WHEN EXISTS (SELECT 1 FROM free_room) THEN $10 ELSE $9 END
                 WHERE user_id = $1 AND source = $2
                   AND status::text = ANY($4::text[]) AND spent_micros < $3
                   AND NOT EXISTS (SELECT 1 FROM room)
                 RETURNING 1
             ), spent AS (
                 SELECT 1 FROM import_run
                 WHERE user_id = $1 AND source = $2 AND spent_micros >= $3
             ), in_run AS (
                 INSERT INTO import_calls_daily (day, user_id, toolkit, calls, spent_micros)
                 SELECT (NOW() AT TIME ZONE 'utc')::date, $1, $2, 1, $12
                 WHERE EXISTS (SELECT 1 FROM counted)
                 ON CONFLICT (day, user_id, toolkit) DO UPDATE
                 SET calls = import_calls_daily.calls + 1,
                     spent_micros = import_calls_daily.spent_micros + $12
                 RETURNING 1
             ), outside AS (
                 INSERT INTO import_calls_daily
                     (day, user_id, toolkit, calls, spent_micros, outside_spent_micros)
                 SELECT (NOW() AT TIME ZONE 'utc')::date, $1, $2, 1, $12, $12
                 WHERE NOT EXISTS (SELECT 1 FROM active)
                   AND NOT EXISTS (SELECT 1 FROM spent)
                   AND EXISTS (SELECT 1 FROM room)
                 ON CONFLICT (day, user_id, toolkit) DO UPDATE
                 SET calls = import_calls_daily.calls + 1,
                     spent_micros = import_calls_daily.spent_micros + $12,
                     outside_spent_micros = import_calls_daily.outside_spent_micros + $12
                 WHERE import_calls_daily.outside_spent_micros < $6
                 RETURNING 1
             ), org AS (
                 INSERT INTO import_org_spend_daily (day, account, spent_micros)
                 SELECT (NOW() AT TIME ZONE 'utc')::date, (SELECT account FROM account), $12
                 WHERE EXISTS (SELECT 1 FROM counted) OR EXISTS (SELECT 1 FROM outside)
                 ON CONFLICT (day, account) DO UPDATE
                 SET spent_micros = import_org_spend_daily.spent_micros + $12
                 RETURNING 1
             ), free_used AS (
                 INSERT INTO import_free_spend (account, spent_micros)
                 SELECT (SELECT account FROM account), $12
                 WHERE EXISTS (SELECT 1 FROM free)
                   AND (EXISTS (SELECT 1 FROM counted) OR EXISTS (SELECT 1 FROM outside))
                 ON CONFLICT (account) DO UPDATE
                 SET spent_micros = import_free_spend.spent_micros + $12
                 RETURNING 1
             )
             SELECT EXISTS (SELECT 1 FROM counted),
                    EXISTS (SELECT 1 FROM outside),
                    EXISTS (SELECT 1 FROM spent) OR EXISTS (SELECT 1 FROM stopped),
                    EXISTS (SELECT 1 FROM active),
                    EXISTS (SELECT 1 FROM org_room),
                    EXISTS (SELECT 1 FROM free_room)"
        ))
        .bind(user.as_ref())
        .bind(source.as_ref())
        .bind(as_i64(limits.run_ceiling))
        .bind(ACTIVE.as_slice())
        .bind(CALL_CEILING_REACHED)
        .bind(as_i64(limits.outside_runs_per_day))
        .bind(as_i64(limits.org_per_day))
        .bind(limits.free.map(as_i64))
        .bind(FREE_IMPORTS_USED)
        .bind(ORG_CALLS_USED)
        .bind(limits.purchased)
        .bind(as_i64(limits.price))
        .fetch_one(&self.pool)
        .await?;
        let verdict = if counted || outside {
            ImportCall::Allowed
        } else if at_ceiling {
            ImportCall::CeilingReached
        } else if !free_room {
            ImportCall::FreeAllowanceUsed
        } else if !org_room {
            ImportCall::OrgCapReached
        } else if active {
            // Active with room, yet not counted: a concurrent call took the
            // run to its ceiling.
            ImportCall::CeilingReached
        } else {
            ImportCall::DailyCapReached
        };
        if let Some(kind) = verdict.tripped() {
            self.record_trip(user, source, kind).await;
        }
        Ok(verdict)
    }
}
