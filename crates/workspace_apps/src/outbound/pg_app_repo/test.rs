//! The repository on a migrated database.

use chrono::Utc;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;
use uuid::{Uuid, uuid};

use super::*;
use crate::example::intake_board;

const TEAM_A: Uuid = uuid!("a0000000-0000-0000-0000-00000000000a");

fn app() -> App {
    App {
        id: Uuid::now_v7(),
        name: "Client intake".to_owned(),
        user_id: MacroUserIdStr::try_from("macro|alice@test.com".to_owned()).unwrap(),
        team_id: Some(TEAM_A),
        current_version: 1,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

fn version(number: i32, html: &str) -> AppVersion {
    let example = intake_board();
    AppVersion {
        version: number,
        source: AppSource {
            html: html.to_owned(),
            ..example.source
        },
        queries: example.queries,
        manifest: example.manifest,
        note: format!("version {number}"),
        created_by: "macro|alice@test.com".to_owned(),
        created_at: Utc::now(),
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn an_app_keeps_every_version_and_refuses_a_stale_one(pool: PgPool) {
    let repo = PgAppRepo::new(pool);
    let app = app();
    repo.create(&app, &version(1, "<p>one</p>"), AppSharing::Team)
        .await
        .unwrap();

    assert!(
        repo.add_version(app.id, &version(2, "<p>two</p>"))
            .await
            .unwrap()
    );
    // A second edit made from version 1 does not land.
    assert!(
        !repo
            .add_version(app.id, &version(2, "<p>other</p>"))
            .await
            .unwrap()
    );

    let stored = repo.get(app.id).await.unwrap().unwrap();
    assert_eq!(stored.app.current_version, 2);
    assert_eq!(stored.sharing, AppSharing::Team);
    let versions: Vec<(i32, String)> = repo
        .list_versions(app.id)
        .await
        .unwrap()
        .into_iter()
        .map(|version| (version.version, version.source.html))
        .collect();
    assert_eq!(
        versions,
        vec![(2, "<p>two</p>".to_owned()), (1, "<p>one</p>".to_owned())]
    );
    let first = repo.get_version(app.id, 1).await.unwrap().unwrap();
    assert_eq!(first.queries, intake_board().queries);
    assert_eq!(first.manifest, intake_board().manifest);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_consent_is_per_viewer_and_a_new_one_replaces_it(pool: PgPool) {
    let repo = PgAppRepo::new(pool.clone());
    let app = app();
    repo.create(&app, &version(1, "<p>one</p>"), AppSharing::Team)
        .await
        .unwrap();
    let bob = MacroUserIdStr::try_from("macro|bob@test.com".to_owned()).unwrap();
    let alice = app.user_id.clone();
    let narrow = AppManifest {
        tasks: true,
        ..AppManifest::default()
    };
    let wide = AppManifest {
        contacts: true,
        ..narrow.clone()
    };

    assert_eq!(repo.get_consent(app.id, &bob).await.unwrap(), None);
    repo.set_consent(app.id, &bob, &narrow).await.unwrap();
    repo.set_consent(app.id, &bob, &wide).await.unwrap();

    assert_eq!(repo.get_consent(app.id, &bob).await.unwrap(), Some(wide));
    assert_eq!(repo.get_consent(app.id, &alice).await.unwrap(), None);
    // Deleting the app drops its consents with it.
    assert!(repo.delete(app.id).await.unwrap());
    let consents: i64 = sqlx::query_scalar("SELECT count(*) FROM app_consents WHERE app_id = $1")
        .bind(app.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(consents, 0);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn deleting_an_app_drops_its_versions_and_grants(pool: PgPool) {
    let repo = PgAppRepo::new(pool.clone());
    let app = app();
    repo.create(&app, &version(1, "<p>one</p>"), AppSharing::Team)
        .await
        .unwrap();

    assert!(repo.delete(app.id).await.unwrap());

    let grants: i64 = sqlx::query_scalar("SELECT count(*) FROM entity_access WHERE entity_id = $1")
        .bind(app.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM app_versions WHERE app_id = $1")
        .bind(app.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!((grants, versions), (0, 0));
    assert!(!repo.delete(app.id).await.unwrap());
}

/// The levels of the team grants on `app`.
async fn team_grants(pool: &PgPool, app: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT access_level::text FROM entity_access
         WHERE entity_id = $1 AND source_type = 'team'",
    )
    .bind(app)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn each_sharing_is_one_team_grant_at_its_level(pool: PgPool) {
    let repo = PgAppRepo::new(pool.clone());
    let app = app();
    repo.create(&app, &version(1, "<p>one</p>"), AppSharing::TeamEdit)
        .await
        .unwrap();

    let created = repo.get(app.id).await.unwrap().unwrap().sharing;
    let created_grant = team_grants(&pool, app.id).await;
    repo.set_sharing(app.id, TEAM_A, AppSharing::Team)
        .await
        .unwrap();
    let used = repo.get(app.id).await.unwrap().unwrap().sharing;
    let used_grant = team_grants(&pool, app.id).await;
    repo.set_sharing(app.id, TEAM_A, AppSharing::TeamEdit)
        .await
        .unwrap();
    let edited = repo.get(app.id).await.unwrap().unwrap().sharing;
    repo.set_sharing(app.id, TEAM_A, AppSharing::Private)
        .await
        .unwrap();
    let private = repo.get(app.id).await.unwrap().unwrap().sharing;

    assert_eq!(created, AppSharing::TeamEdit);
    assert_eq!(created_grant, vec!["edit".to_owned()]);
    assert_eq!(used, AppSharing::Team);
    assert_eq!(used_grant, vec!["view".to_owned()]);
    assert_eq!(edited, AppSharing::TeamEdit);
    assert_eq!(private, AppSharing::Private);
    assert!(team_grants(&pool, app.id).await.is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_trashed_app_serves_no_version_to_any_caller(pool: PgPool) {
    let repo = PgAppRepo::new(pool);
    let app = app();
    repo.create(&app, &version(1, "<p>one</p>"), AppSharing::Team)
        .await
        .unwrap();

    assert!(repo.set_trashed(app.id, true).await.unwrap());
    // A published page or an open frame reads the version it holds by
    // number, without the app; the trash still stops it.
    let while_trashed = repo.get_version(app.id, 1).await.unwrap();
    let history_while_trashed = repo.list_versions(app.id).await.unwrap();
    assert!(repo.set_trashed(app.id, false).await.unwrap());
    let restored = repo.get_version(app.id, 1).await.unwrap();

    assert!(while_trashed.is_none());
    assert!(history_while_trashed.is_empty());
    assert!(restored.is_some());
    assert!(repo.get(app.id).await.unwrap().is_some());
}
