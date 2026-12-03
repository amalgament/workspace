use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::{Pool, Postgres};

use crate::domain::team_admin::TeamAdminReads;
use crate::outbound::team_repo::TeamRepositoryImpl;

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("teams"))
)]
async fn a_seat_row_marks_its_user_as_a_support_seat(pool: Pool<Postgres>) -> anyhow::Result<()> {
    sqlx::query!(
        "INSERT INTO amalgament_staff_seat (platform_user_id, platform_org_id, macro_user_id) \
         VALUES ('aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa', 'bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb', 'macro|user2@user.com')",
    )
    .execute(&pool)
    .await?;
    let repo = TeamRepositoryImpl::new(pool);

    assert!(
        repo.is_staff_support_seat(&MacroUserIdStr::parse_from_str("macro|USER2@user.com")?)
            .await?
    );
    assert!(
        !repo
            .is_staff_support_seat(&MacroUserIdStr::parse_from_str("macro|user3@user.com")?)
            .await?
    );
    Ok(())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("teams"))
)]
async fn user_team_ids_lists_the_one_team(pool: Pool<Postgres>) -> anyhow::Result<()> {
    let repo = TeamRepositoryImpl::new(pool);

    let teams = repo
        .user_team_ids(&MacroUserIdStr::parse_from_str("macro|user2@user.com")?)
        .await?;
    let none = repo
        .user_team_ids(&MacroUserIdStr::parse_from_str("macro|user3@user.com")?)
        .await?;

    assert_eq!(
        teams,
        vec![uuid::Uuid::parse_str(
            "11111111-1111-1111-1111-111111111111"
        )?]
    );
    assert!(none.is_empty());
    Ok(())
}
