//! Where a person's imports from one connected app stand, so the sweeper
//! knows when a connection made once to import may be disconnected.

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;

use super::PgImportRepo;
use crate::domain::models::{AppImportActivity, ImportSource, mapped::ledger_source};
use crate::domain::ports::Result;

#[cfg(test)]
mod test;

impl PgImportRepo {
    /// `user`'s imports through `sources` (workspace runs) and mapped
    /// imports of `toolkit`: busy while any is planning, staged, writing,
    /// proposed or copying; otherwise how the latest one that finished
    /// ended. A workspace import is clean when it completed without an
    /// error and left no staged row with a failure; a mapped one when it
    /// completed without an error and no resource failed, was left
    /// unconfirmed, or stopped at its cap.
    pub(super) async fn app_activity(
        &self,
        user: &MacroUserIdStr<'static>,
        sources: &[ImportSource],
        toolkit: &str,
    ) -> Result<AppImportActivity> {
        let sources: Vec<String> = sources.iter().map(|s| s.as_ref().to_owned()).collect();
        let mapped_source = ledger_source(toolkit);
        let busy = sqlx::query_scalar!(
            r#"
            SELECT (
                EXISTS (
                    SELECT 1 FROM import_run
                    WHERE user_id = $1 AND source = ANY($2::text[])
                      AND status::text IN ('running', 'ready', 'importing')
                )
                OR EXISTS (
                    SELECT 1 FROM import_mapped_run
                    WHERE user_id = $1 AND toolkit = $3
                      AND status IN ('proposed', 'copying')
                )
            ) AS "busy!"
            "#,
            user.as_ref(),
            &sources,
            toolkit,
        )
        .fetch_one(&self.pool)
        .await?;
        if busy {
            return Ok(AppImportActivity::Busy);
        }
        let latest = sqlx::query!(
            r#"
            SELECT finished_at AS "finished_at!", clean AS "clean!" FROM (
                SELECT run.updated_at AS finished_at,
                       (run.status::text = 'completed' AND run.error IS NULL
                        AND NOT EXISTS (
                            SELECT 1 FROM import_entity entity
                            WHERE entity.user_id = $1 AND entity.source = run.source
                              AND entity.status = 'staged' AND entity.last_error IS NOT NULL
                        )) AS clean
                FROM import_run run
                WHERE run.user_id = $1 AND run.source = ANY($2::text[])
                  AND run.status::text IN ('completed', 'failed', 'dismissed')
                UNION ALL
                SELECT mapped.updated_at,
                       (mapped.status = 'completed' AND mapped.error IS NULL
                        AND NOT jsonb_path_exists(
                            mapped.progress,
                            '$[*] ? (@.failed > 0 || @.unconfirmed > 0 || @.capped == true)'
                        )
                        AND NOT EXISTS (
                            SELECT 1 FROM import_entity entity
                            WHERE entity.user_id = $1 AND entity.source = $4
                              AND entity.status = 'importing'
                        ))
                FROM import_mapped_run mapped
                WHERE mapped.user_id = $1 AND mapped.toolkit = $3
                  AND mapped.status IN ('completed', 'failed', 'dismissed')
            ) finished
            ORDER BY finished_at DESC
            LIMIT 1
            "#,
            user.as_ref(),
            &sources,
            toolkit,
            mapped_source,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(match latest {
            None => AppImportActivity::Never,
            Some(row) if row.clean => AppImportActivity::Clean {
                finished_at: row.finished_at as DateTime<Utc>,
            },
            Some(_) => AppImportActivity::Unclean,
        })
    }
}
