use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;

use crate::domain::ports::ProjectRepo;
use crate::outbound::pg_project_repo::tests::test_repo;

const BOB_FOLDER: &str = "a5000000-0000-0000-0000-0000000000e1";

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(
        path = "../../../../../entity_access/fixtures",
        scripts("support_full_access")
    )
)]
async fn a_listed_seat_lists_its_teams_private_folders(pool: PgPool) -> anyhow::Result<()> {
    let repo = test_repo(pool.clone());
    let folders = |projects: Vec<model::project::Project>| {
        projects
            .into_iter()
            .map(|project| project.id)
            .collect::<Vec<_>>()
    };

    let seat = repo
        .get_accessible_projects_for_user("macro|sfa-seat-a@example.com")
        .await?;
    assert_eq!(folders(seat), [BOB_FOLDER]);
    let owner = repo
        .get_accessible_projects_for_user("macro|sfa-bob@example.com")
        .await?;
    assert_eq!(folders(owner), [BOB_FOLDER]);

    // An ordinary member and a seat that is not listed staff list through
    // the ordinary query, as before: nothing of Bob's.
    for viewer in [
        "macro|sfa-alice@example.com",
        "macro|sfa-unlisted-a@example.com",
    ] {
        let projects = repo.get_accessible_projects_for_user(viewer).await?;
        assert!(projects.is_empty(), "{viewer}");
        assert!(
            super::accessible_projects(&pool, viewer).await?.is_none(),
            "{viewer} must list through the ordinary query"
        );
    }
    // Another team's listed seat never lists this team's folders.
    let other_team = repo
        .get_accessible_projects_for_user("macro|sfa-seat-b@example.com")
        .await?;
    assert!(other_team.is_empty());

    let audited = sqlx::query_scalar!(
        "SELECT macro_user_id FROM amalgament_support_access_audit
         WHERE entity_type = 'project' AND action = 'list' ORDER BY macro_user_id"
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        audited,
        [
            "macro|sfa-seat-a@example.com",
            "macro|sfa-seat-b@example.com"
        ]
    );
    Ok(())
}
