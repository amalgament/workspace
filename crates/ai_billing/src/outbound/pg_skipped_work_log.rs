//! Postgres-backed [`SkippedWorkLog`] over `ai_skipped_work`.

use crate::domain::{SkippedWorkLog, TEAM_SHARED_SKIPS};
use ai_usage::AiFeature;
use chrono::NaiveDate;
use macro_user_id::user_id::MacroUserIdStr;
use rootcause::prelude::ResultExt as _;
use sqlx::PgPool;
use std::{collections::BTreeMap, str::FromStr};

#[cfg(test)]
mod test;

/// Counts skipped AI work per person, feature and day.
#[derive(Clone)]
pub struct PgSkippedWorkLog {
    pool: PgPool,
}

impl PgSkippedWorkLog {
    /// Create a log over a connection pool.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl SkippedWorkLog for PgSkippedWorkLog {
    async fn record(
        &self,
        user: &MacroUserIdStr<'_>,
        feature: AiFeature,
    ) -> Result<(), rootcause::Report> {
        sqlx::query!(
            r#"
            INSERT INTO ai_skipped_work (user_id, feature, day, count)
            VALUES ($1, $2, CURRENT_DATE, 1)
            ON CONFLICT (user_id, feature, day)
            DO UPDATE SET count = ai_skipped_work.count + 1
            "#,
            user.as_ref(),
            feature.to_string(),
        )
        .execute(&self.pool)
        .await
        .context("failed to count skipped AI work")?;
        Ok(())
    }

    async fn counts(
        &self,
        viewer: &MacroUserIdStr<'_>,
        since: NaiveDate,
    ) -> Result<BTreeMap<AiFeature, i64>, rootcause::Report> {
        let shared: Vec<String> = TEAM_SHARED_SKIPS.iter().map(ToString::to_string).collect();
        // A person belongs to at most one team (`team_user_user_id_unique`).
        let rows = sqlx::query!(
            r#"
            SELECT w.feature, SUM(w.count)::BIGINT AS "count!"
            FROM ai_skipped_work w
            WHERE w.day >= $2
              AND (
                w.user_id = $1
                OR (
                  w.feature = ANY($3)
                  AND w.user_id IN (
                    SELECT member.user_id
                    FROM team_user member
                    JOIN team_user me ON me.team_id = member.team_id
                    WHERE me.user_id = $1
                  )
                )
              )
            GROUP BY w.feature
            "#,
            viewer.as_ref(),
            since,
            &shared,
        )
        .fetch_all(&self.pool)
        .await
        .context("failed to read skipped AI work")?;
        Ok(rows
            .into_iter()
            .filter_map(|row| match AiFeature::from_str(&row.feature) {
                Ok(feature) => Some((feature, row.count)),
                Err(_) => {
                    tracing::warn!(feature = %row.feature, "unknown skipped AI feature");
                    None
                }
            })
            .collect())
    }
}
