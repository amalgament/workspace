use chrono::{Duration, SubsecRound, Utc};
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;
use uuid::Uuid;

use super::*;
use crate::outbound::pg_import_repo::test::ledger_actor;

async fn workspace_run(
    pool: &PgPool,
    user: &MacroUserIdStr<'static>,
    status: &str,
    error: Option<&str>,
    at: DateTime<Utc>,
) {
    sqlx::query!(
        r#"INSERT INTO import_run (user_id, source, status, error, updated_at)
           VALUES ($1, 'hubspot', $2::text::import_run_status, $3, $4)
           ON CONFLICT (user_id, source) DO UPDATE
           SET status = EXCLUDED.status, error = EXCLUDED.error, updated_at = EXCLUDED.updated_at"#,
        user.as_ref(),
        status,
        error,
        at,
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn mapped_run(
    pool: &PgPool,
    user: &MacroUserIdStr<'static>,
    status: &str,
    progress: serde_json::Value,
    at: DateTime<Utc>,
) {
    sqlx::query!(
        r#"INSERT INTO import_mapped_run (id, user_id, toolkit, status, plan, estimate, progress, updated_at)
           VALUES ($1, $2, 'hubspot', $3, '{}'::jsonb, '{}'::jsonb, $4, $5)"#,
        Uuid::now_v7(),
        user.as_ref(),
        status,
        progress,
        at,
    )
    .execute(pool)
    .await
    .unwrap();
}

fn resource(failed: u64, unconfirmed: u64, capped: bool) -> serde_json::Value {
    serde_json::json!([{
        "tool": "HUBSPOT_LIST_CONTACTS", "read": 10, "copied": 10, "skipped": 0,
        "failed": failed, "unconfirmed": unconfirmed, "calls": 1, "done": !capped,
        "capped": capped
    }])
}

/// An app's imports are busy while anything is planned, staged, written,
/// proposed or copied, and otherwise as clean as the latest that finished.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_apps_imports_are_clean_only_when_the_latest_left_nothing_behind(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let user = ledger_actor(&pool, "one-time-activity").await;
    let activity = || repo.app_activity(&user, &[ImportSource::Hubspot], "hubspot");
    let start = (Utc::now() - Duration::hours(10)).trunc_subsecs(0);

    assert_eq!(activity().await.unwrap(), AppImportActivity::Never);

    // A plan waiting for approval is a staged import.
    workspace_run(&pool, &user, "ready", None, start).await;
    assert_eq!(activity().await.unwrap(), AppImportActivity::Busy);

    let done = start + Duration::hours(1);
    workspace_run(&pool, &user, "completed", None, done).await;
    assert_eq!(
        activity().await.unwrap(),
        AppImportActivity::Clean { finished_at: done }
    );

    // A row left staged with a failure is something to retry.
    sqlx::query!(
        "INSERT INTO import_entity (user_id, source, foreign_id, status, initiator, last_error)
         VALUES ($1, 'hubspot', 'contact:1', 'staged', 'one_click', 'refused')",
        user.as_ref(),
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(activity().await.unwrap(), AppImportActivity::Unclean);
    sqlx::query!(
        "DELETE FROM import_entity WHERE user_id = $1",
        user.as_ref()
    )
    .execute(&pool)
    .await
    .unwrap();

    // A failed or cancelled run is not clean.
    workspace_run(&pool, &user, "dismissed", None, done).await;
    assert_eq!(activity().await.unwrap(), AppImportActivity::Unclean);
    workspace_run(&pool, &user, "completed", Some("stopped"), done).await;
    assert_eq!(activity().await.unwrap(), AppImportActivity::Unclean);
    workspace_run(&pool, &user, "completed", None, done).await;

    // Mapped imports of the same app count too, the latest deciding.
    mapped_run(&pool, &user, "copying", resource(0, 0, false), done).await;
    assert_eq!(activity().await.unwrap(), AppImportActivity::Busy);
    sqlx::query!(
        "UPDATE import_mapped_run SET status = 'completed', progress = $2 WHERE user_id = $1",
        user.as_ref(),
        resource(0, 0, true),
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE import_mapped_run SET updated_at = $2 WHERE user_id = $1",
        user.as_ref(),
        done + Duration::hours(1),
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        activity().await.unwrap(),
        AppImportActivity::Unclean,
        "stopped at its cap"
    );
    let later = done + Duration::hours(2);
    mapped_run(&pool, &user, "completed", resource(0, 1, false), later).await;
    assert_eq!(
        activity().await.unwrap(),
        AppImportActivity::Unclean,
        "a record unconfirmed"
    );
    let latest = done + Duration::hours(3);
    mapped_run(&pool, &user, "completed", resource(0, 0, false), latest).await;
    assert_eq!(
        activity().await.unwrap(),
        AppImportActivity::Clean {
            finished_at: latest
        }
    );

    // Another app's imports and another person's say nothing about it.
    assert_eq!(
        repo.app_activity(&user, &[ImportSource::Notion], "notion")
            .await
            .unwrap(),
        AppImportActivity::Never
    );
    let other = ledger_actor(&pool, "one-time-other").await;
    assert_eq!(
        repo.app_activity(&other, &[ImportSource::Hubspot], "hubspot")
            .await
            .unwrap(),
        AppImportActivity::Never
    );
}
