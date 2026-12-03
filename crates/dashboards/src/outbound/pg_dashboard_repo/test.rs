//! The repository on a migrated database.

use chrono::Utc;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;
use uuid::{Uuid, uuid};
use workspace_query::{QueryFilters, QueryKind, QuerySpec, RecordSource};

use super::*;
use crate::domain::models::WidgetDisplay;

const TEAM_A: Uuid = uuid!("a0000000-0000-0000-0000-00000000000a");

fn dashboard() -> Dashboard {
    Dashboard {
        id: Uuid::now_v7(),
        name: "Pipeline".to_owned(),
        user_id: MacroUserIdStr::try_from("macro|alice@test.com".to_owned()).unwrap(),
        team_id: Some(TEAM_A),
        widgets: vec![Widget {
            id: Uuid::now_v7(),
            title: "Open tasks".to_owned(),
            query: QuerySpec {
                source: RecordSource::Tasks,
                filters: QueryFilters::default(),
                query: QueryKind::Count,
            },
            display: WidgetDisplay::Number,
        }],
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_dashboard_round_trips_with_its_sharing(pool: PgPool) {
    let repo = PgDashboardRepo::new(pool);
    let dashboard = dashboard();

    repo.create(&dashboard, DashboardSharing::Team)
        .await
        .unwrap();
    let stored = repo.get(dashboard.id).await.unwrap().unwrap();
    repo.set_sharing(dashboard.id, TEAM_A, DashboardSharing::Private)
        .await
        .unwrap();
    let unshared = repo.get(dashboard.id).await.unwrap().unwrap();

    assert_eq!(stored.sharing, DashboardSharing::Team);
    assert_eq!(stored.dashboard.widgets, dashboard.widgets);
    assert_eq!(unshared.sharing, DashboardSharing::Private);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn an_unknown_widget_version_is_refused(pool: PgPool) {
    let repo = PgDashboardRepo::new(pool.clone());
    let dashboard = dashboard();
    repo.create(&dashboard, DashboardSharing::Private)
        .await
        .unwrap();
    sqlx::query("UPDATE dashboard_entities SET widgets_version = 2 WHERE id = $1")
        .bind(dashboard.id)
        .execute(&pool)
        .await
        .unwrap();

    assert!(matches!(
        repo.get(dashboard.id).await,
        Err(PgDashboardError::UnknownVersion(2))
    ));
}
