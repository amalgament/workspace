//! The repository on a migrated database.

use chrono::Duration;
use macro_db_migrator::MACRO_DB_MIGRATIONS;

use super::*;
use crate::domain::models::Target;
use crate::domain::platforms::Platform;

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|owner@example.com".to_owned()).unwrap()
}

fn post(minutes: i64, status: PostStatus) -> ScheduledPost {
    let now = Utc::now();
    ScheduledPost {
        id: PostId::generate(),
        user_id: owner(),
        content: PostContent {
            text: "Doors open at nine".to_owned(),
            ..PostContent::default()
        },
        deliveries: vec![Delivery::pending(Target {
            platform: Platform::Facebook,
            destination: "1234".to_owned(),
        })],
        scheduled_at: Some(now + Duration::minutes(minutes)),
        time_zone: Tz::America__Denver,
        status,
        approval: ApprovalState::NotAsked,
        approval_id: None,
        error: None,
        revision: 0,
        created_at: now,
        updated_at: now,
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/owner.sql")
)]
async fn a_post_round_trips_and_only_its_owner_reads_it(pool: PgPool) {
    let repo = PgPostRepo::new(pool);
    let post = post(30, PostStatus::Scheduled);
    let other = MacroUserIdStr::try_from("macro|other@example.com".to_owned()).unwrap();

    repo.insert(&post).await.unwrap();
    let read = repo.get(&owner(), post.id).await.unwrap().unwrap();
    let hidden = repo.get(&other, post.id).await.unwrap();

    assert_eq!(read.content, post.content);
    assert_eq!(read.deliveries, post.deliveries);
    assert_eq!(read.time_zone, post.time_zone);
    assert_eq!(read.status, PostStatus::Scheduled);
    assert!(hidden.is_none());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/owner.sql")
)]
async fn an_update_from_a_stale_revision_changes_nothing(pool: PgPool) {
    let repo = PgPostRepo::new(pool);
    let post = post(30, PostStatus::Scheduled);
    repo.insert(&post).await.unwrap();
    let mut first = post.clone();
    first.status = PostStatus::Posting;
    first.revision = 1;
    let mut second = post.clone();
    second.status = PostStatus::Canceled;
    second.revision = 1;

    let won = repo.update(&first, 0).await.unwrap();
    let lost = repo.update(&second, 0).await.unwrap();

    assert!(won);
    assert!(!lost);
    assert_eq!(
        repo.get(&owner(), post.id).await.unwrap().unwrap().status,
        PostStatus::Posting
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../fixtures/owner.sql")
)]
async fn the_scheduler_scans_find_only_their_posts(pool: PgPool) {
    let repo = PgPostRepo::new(pool);
    let due = post(-1, PostStatus::Scheduled);
    let later = post(60, PostStatus::Scheduled);
    let draft = post(-1, PostStatus::Draft);
    let mut stalled = post(-60, PostStatus::Posting);
    stalled.updated_at = Utc::now() - Duration::hours(1);
    for post in [&due, &later, &draft, &stalled] {
        repo.insert(post).await.unwrap();
    }

    let due_now: Vec<PostId> = repo
        .due(Utc::now(), 10)
        .await
        .unwrap()
        .into_iter()
        .map(|post| post.id)
        .collect();
    let unasked: Vec<PostId> = repo
        .unasked(10)
        .await
        .unwrap()
        .into_iter()
        .map(|post| post.id)
        .collect();
    let stopped: Vec<PostId> = repo
        .stalled(Utc::now() - Duration::minutes(20), 10)
        .await
        .unwrap()
        .into_iter()
        .map(|post| post.id)
        .collect();
    let scheduled = repo
        .list(
            &owner(),
            &PostFilter {
                status: Some(PostStatus::Scheduled),
                ..PostFilter::default()
            },
            10,
        )
        .await
        .unwrap();

    assert_eq!(due_now, vec![due.id]);
    assert_eq!(unasked.len(), 2);
    assert!(unasked.contains(&due.id) && unasked.contains(&later.id));
    assert_eq!(stopped, vec![stalled.id]);
    assert_eq!(scheduled.len(), 2);
    assert_eq!(scheduled[0].id, due.id);
}
