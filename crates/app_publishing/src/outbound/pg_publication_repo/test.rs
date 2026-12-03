//! The repository on a migrated database.

use chrono::{Duration, Utc};
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;
use uuid::{Uuid, uuid};
use workspace_apps::domain::models::{App, AppSharing, AppVersion};
use workspace_apps::domain::ports::AppRepo;
use workspace_apps::example::intake_board;
use workspace_apps::outbound::pg_app_repo::PgAppRepo;

use super::*;
use crate::domain::policy::AiAccess;

const TEAM_A: Uuid = uuid!("a0000000-0000-0000-0000-00000000000a");

fn alice() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|alice@test.com".to_owned()).unwrap()
}

async fn stored_app(pool: &PgPool) -> Uuid {
    let example = intake_board();
    let app = App {
        id: Uuid::now_v7(),
        name: "Listings".to_owned(),
        user_id: alice(),
        team_id: Some(TEAM_A),
        current_version: 1,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let first = AppVersion {
        version: 1,
        source: example.source,
        queries: example.queries,
        manifest: example.manifest,
        note: String::new(),
        created_by: alice().as_ref().to_owned(),
        created_at: Utc::now(),
    };
    PgAppRepo::new(pool.clone())
        .create(&app, &first, AppSharing::Private)
        .await
        .unwrap();
    app.id
}

fn publication(app_id: Uuid, slug: &str, audience: Audience) -> Publication {
    Publication {
        id: Uuid::now_v7(),
        app_id,
        slug: slug.to_owned(),
        version: 1,
        owner_id: alice(),
        team_id: Some(TEAM_A),
        policy: PublicationPolicy {
            audience,
            queries: BTreeSet::from(["open".to_owned()]),
            inserts: Vec::new(),
            ai: AiAccess::Off,
        },
        invites: BTreeSet::from(["guest@example.com".to_owned()]),
        published_at: Utc::now(),
        home: false,
        indexed: false,
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn republishing_keeps_the_link_and_ends_sign_ins(pool: PgPool) {
    let app_id = stored_app(&pool).await;
    let repo = PgPublicationRepo::new(pool);
    let first = repo
        .save(&publication(app_id, "abcdefghijkl", Audience::Invite))
        .await
        .unwrap();
    assert_eq!(
        repo.by_slug("abcdefghijkl").await.unwrap(),
        Some(first.clone())
    );

    let expires = Utc::now() + Duration::hours(1);
    repo.put_code(first.id, "guest@example.com", b"hash", expires)
        .await
        .unwrap();
    repo.put_visitor(
        b"token",
        &StoredVisitor {
            publication_id: first.id,
            email: "guest@example.com".to_owned(),
            expires_at: expires,
        },
    )
    .await
    .unwrap();

    // A second save with another id and link keeps the first ones.
    let again = repo
        .save(&publication(app_id, "zzzzzzzzzzzz", Audience::Public))
        .await
        .unwrap();
    assert_eq!(again.id, first.id);
    assert_eq!(again.slug, "abcdefghijkl");
    assert_eq!(again.policy.audience, Audience::Public);
    assert_eq!(
        repo.try_code(first.id, "guest@example.com").await.unwrap(),
        None
    );
    assert_eq!(repo.visitor(b"token").await.unwrap(), None);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_code_counts_its_tries_and_resets_when_sent_again(pool: PgPool) {
    let app_id = stored_app(&pool).await;
    let repo = PgPublicationRepo::new(pool);
    let stored = repo
        .save(&publication(app_id, "abcdefghijkl", Audience::Invite))
        .await
        .unwrap();
    let expires = Utc::now() + Duration::minutes(10);
    repo.put_code(stored.id, "guest@example.com", b"one", expires)
        .await
        .unwrap();
    assert_eq!(
        repo.try_code(stored.id, "guest@example.com")
            .await
            .unwrap()
            .map(|code| code.tries),
        Some(1)
    );
    assert_eq!(
        repo.try_code(stored.id, "guest@example.com")
            .await
            .unwrap()
            .map(|code| code.tries),
        Some(2)
    );
    repo.put_code(stored.id, "guest@example.com", b"two", expires)
        .await
        .unwrap();
    let code = repo
        .try_code(stored.id, "guest@example.com")
        .await
        .unwrap()
        .unwrap();
    assert_eq!((code.code_hash, code.tries), (b"two".to_vec(), 1));
    repo.delete_code(stored.id, "guest@example.com")
        .await
        .unwrap();
    assert_eq!(
        repo.try_code(stored.id, "guest@example.com").await.unwrap(),
        None
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn deleting_the_app_takes_the_publication_down(pool: PgPool) {
    let app_id = stored_app(&pool).await;
    let repo = PgPublicationRepo::new(pool.clone());
    repo.save(&publication(app_id, "abcdefghijkl", Audience::Public))
        .await
        .unwrap();
    assert!(PgAppRepo::new(pool).delete(app_id).await.unwrap());
    assert_eq!(repo.by_app(app_id).await.unwrap(), None);
    assert!(!repo.delete(app_id).await.unwrap());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn names_are_first_and_last_and_never_an_email(pool: PgPool) {
    // Alice has a full name, Bob only a first one ("N/A" is a left-out
    // part), Carol none at all.
    sqlx::query!(
        "INSERT INTO macro_user_info (macro_user_id, first_name, last_name) VALUES
         ('a1000000-0000-0000-0000-000000000001', 'Alice', 'Ames'),
         ('a1000000-0000-0000-0000-000000000002', 'Bob', 'N/A')
         ON CONFLICT (macro_user_id) DO UPDATE
         SET first_name = EXCLUDED.first_name, last_name = EXCLUDED.last_name",
    )
    .execute(&pool)
    .await
    .unwrap();
    let repo = PgPublicationRepo::new(pool);
    let names = repo
        .names(&[
            "macro|alice@test.com".to_owned(),
            "macro|bob@test.com".to_owned(),
            "macro|carol@test.com".to_owned(),
        ])
        .await
        .unwrap();
    assert_eq!(
        names,
        HashMap::from([
            ("macro|alice@test.com".to_owned(), "Alice Ames".to_owned()),
            ("macro|bob@test.com".to_owned(), "Bob".to_owned()),
        ])
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_taken_down_app_keeps_its_link_name(pool: PgPool) {
    let app_id = stored_app(&pool).await;
    let repo = PgPublicationRepo::new(pool);
    assert_eq!(repo.kept_slug(app_id).await.unwrap(), None);
    repo.save(&publication(app_id, "abcdefghijkl", Audience::Public))
        .await
        .unwrap();
    assert!(repo.delete(app_id).await.unwrap());
    assert_eq!(repo.by_app(app_id).await.unwrap(), None);
    assert_eq!(
        repo.kept_slug(app_id).await.unwrap().as_deref(),
        Some("abcdefghijkl")
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_business_has_one_site(pool: PgPool) {
    let first = stored_app(&pool).await;
    let second = stored_app(&pool).await;
    let repo = PgPublicationRepo::new(pool);
    let site = |app_id, slug: &str| Publication {
        home: true,
        ..publication(app_id, slug, Audience::Public)
    };
    repo.save(&site(first, "aaaaaaaaaaaa")).await.unwrap();
    assert_eq!(
        repo.home_of(TEAM_A).await.unwrap().map(|p| p.app_id),
        Some(first)
    );
    // Making another app the site ends the first one's.
    repo.save(&site(second, "bbbbbbbbbbbb")).await.unwrap();
    assert_eq!(
        repo.home_of(TEAM_A).await.unwrap().map(|p| p.app_id),
        Some(second)
    );
    assert!(!repo.by_app(first).await.unwrap().unwrap().home);
}
