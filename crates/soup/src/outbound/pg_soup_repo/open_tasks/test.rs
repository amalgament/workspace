use super::*;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::{Pool, Postgres};

const USER_1: &str = "macro|user-1@test.com";
const USER_2: &str = "macro|user-2@test.com";

async fn names(pool: &Pool<Postgres>, user: &str, limit: u16) -> anyhow::Result<Vec<String>> {
    let user = MacroUserIdStr::parse_from_str(user).unwrap();
    Ok(open_tasks(pool, user, limit)
        .await?
        .into_iter()
        .map(|task| task.name)
        .collect())
}

#[sqlx::test(
    fixtures(path = "../../../../fixtures", scripts("open_tasks")),
    migrator = "MACRO_DB_MIGRATIONS"
)]
async fn lists_open_visible_tasks_assigned_to_the_viewer_newest_first(
    pool: Pool<Postgres>,
) -> anyhow::Result<()> {
    // Not T4 (no access), T5 (completed), T6 (deleted), T7 (someone else's),
    // D8 (not a task) or T9 (shared through a channel the viewer left).
    assert_eq!(
        names(&pool, USER_1, 50).await?,
        ["T1 own", "T2 team", "T3 channel", "T10 two assignees"]
    );
    Ok(())
}

#[sqlx::test(
    fixtures(path = "../../../../fixtures", scripts("open_tasks")),
    migrator = "MACRO_DB_MIGRATIONS"
)]
async fn a_task_the_assignee_cannot_access_never_appears(
    pool: Pool<Postgres>,
) -> anyhow::Result<()> {
    // T4 names user-1 and is the newest open task, but only user-2 holds an
    // entity_access row for it. If the gate compared its own row with itself
    // instead of the candidate, T4 would lead the list.
    assert!(
        !names(&pool, USER_1, 50)
            .await?
            .contains(&"T4 not shared".to_string())
    );
    // T7 names user-2, who cannot see it; T10 names user-2 through a team
    // user-2 is not a member of. user-2 gets nothing.
    assert!(names(&pool, USER_2, 50).await?.is_empty());
    Ok(())
}

#[sqlx::test(
    fixtures(path = "../../../../fixtures", scripts("open_tasks")),
    migrator = "MACRO_DB_MIGRATIONS"
)]
async fn the_limit_keeps_the_most_recently_updated(pool: Pool<Postgres>) -> anyhow::Result<()> {
    assert_eq!(names(&pool, USER_1, 2).await?, ["T1 own", "T2 team"]);
    Ok(())
}
