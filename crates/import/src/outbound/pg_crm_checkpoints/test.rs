use super::*;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::cowlike::CowLike;

const APP: &str = "highlevel_mcp";

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|owner@example.com")
        .unwrap()
        .into_owned()
}

/// The user the pages belong to; pages are deleted with their user.
#[expect(clippy::disallowed_methods, reason = "fixture writes")]
async fn owner(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id)
         VALUES ('019a0000-0000-7000-8000-0000000000c1', 'crm-owner', 'owner@example.com', 'crm-owner')",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "User" (id, email, macro_user_id)
           VALUES ('macro|owner@example.com', 'owner@example.com', '019a0000-0000-7000-8000-0000000000c1')"#,
    )
    .execute(pool)
    .await
    .unwrap();
}

#[expect(clippy::disallowed_methods, reason = "counting kept rows")]
async fn kept_pages(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM import_crm_read_page")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[expect(clippy::disallowed_methods, reason = "ageing fixture rows")]
async fn age_everything(pool: &PgPool) {
    sqlx::query("UPDATE import_crm_read_page SET created_at = NOW() - interval '25 hours'")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE import_crm_read SET started_at = NOW() - interval '25 hours'")
        .execute(pool)
        .await
        .unwrap();
}

fn page(next: Option<&str>, id: &str) -> CheckpointPage {
    CheckpointPage {
        listing: "contacts".to_owned(),
        next: next.map(str::to_owned),
        items: vec![serde_json::json!({ "id": id })],
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
#[expect(clippy::disallowed_methods, reason = "deleting the fixture user")]
async fn a_read_resumes_its_pages_until_it_finishes(pool: PgPool) {
    owner(&pool).await;
    let checkpoints = PgCrmReadCheckpoints::new(pool.clone());
    let first = checkpoints.start(&user(), APP, "loc_1").await.unwrap();
    assert!(first.pages.is_empty());
    assert!(
        checkpoints
            .add(first.id, &page(Some("1:con_a"), "con_a"))
            .await
            .unwrap()
    );
    let other = checkpoints.start(&user(), APP, "loc_2").await.unwrap();
    assert!(
        checkpoints
            .add(other.id, &page(None, "con_c"))
            .await
            .unwrap()
    );

    let resumed = checkpoints.start(&user(), APP, "loc_1").await.unwrap();
    assert_eq!(resumed.pages, [page(Some("1:con_a"), "con_a")]);
    assert!(
        checkpoints
            .add(resumed.id, &page(None, "con_b"))
            .await
            .unwrap()
    );
    checkpoints.finish(resumed.id).await.unwrap();
    assert!(
        checkpoints
            .start(&user(), APP, "loc_1")
            .await
            .unwrap()
            .pages
            .is_empty()
    );
    assert_eq!(
        kept_pages(&pool).await,
        1,
        "another location's read is untouched"
    );

    sqlx::query(r#"DELETE FROM "User" WHERE id = 'macro|owner@example.com'"#)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(kept_pages(&pool).await, 0, "pages go with their user");
}

/// A newer read takes the key over: the older one, still running, can add
/// no more pages and cannot drop the newer one's.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_older_read_cannot_mix_pages_into_a_newer_one(pool: PgPool) {
    owner(&pool).await;
    let checkpoints = PgCrmReadCheckpoints::new(pool.clone());
    let older = checkpoints.start(&user(), APP, "loc_1").await.unwrap();
    let newer = checkpoints.start(&user(), APP, "loc_1").await.unwrap();

    assert!(
        !checkpoints
            .add(older.id, &page(None, "stale"))
            .await
            .unwrap()
    );
    assert!(
        checkpoints
            .add(newer.id, &page(None, "fresh"))
            .await
            .unwrap()
    );
    checkpoints.finish(older.id).await.unwrap();

    let resumed = checkpoints.start(&user(), APP, "loc_1").await.unwrap();
    assert_eq!(resumed.pages, [page(None, "fresh")]);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_read_with_an_expired_page_starts_over(pool: PgPool) {
    owner(&pool).await;
    let checkpoints = PgCrmReadCheckpoints::new(pool.clone());
    let read = checkpoints.start(&user(), APP, "loc_1").await.unwrap();
    checkpoints
        .add(read.id, &page(Some("1:con_a"), "con_a"))
        .await
        .unwrap();
    age_everything(&pool).await;
    checkpoints
        .add(read.id, &page(None, "con_b"))
        .await
        .unwrap();

    assert!(
        checkpoints
            .start(&user(), APP, "loc_1")
            .await
            .unwrap()
            .pages
            .is_empty()
    );
    assert_eq!(
        kept_pages(&pool).await,
        0,
        "the stale read's records are deleted"
    );
}

/// An abandoned read's records do not wait for its next attempt: the sweep
/// deletes anything over a day old, and disconnecting the app deletes the
/// user's pages for it at once.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn abandoned_pages_are_swept_and_dropped_on_disconnect(pool: PgPool) {
    owner(&pool).await;
    let checkpoints = PgCrmReadCheckpoints::new(pool.clone());
    let abandoned = checkpoints.start(&user(), APP, "loc_1").await.unwrap();
    checkpoints
        .add(abandoned.id, &page(Some("1:a"), "con_a"))
        .await
        .unwrap();
    age_everything(&pool).await;
    let recent = checkpoints.start(&user(), APP, "loc_2").await.unwrap();
    checkpoints
        .add(recent.id, &page(Some("1:b"), "con_b"))
        .await
        .unwrap();

    assert_eq!(checkpoints.sweep_expired().await.unwrap(), 1);
    assert_eq!(kept_pages(&pool).await, 1, "a recent read is kept");

    checkpoints.forget_app(&user(), APP).await.unwrap();
    assert_eq!(kept_pages(&pool).await, 0);
    assert!(
        !checkpoints
            .add(recent.id, &page(None, "con_c"))
            .await
            .unwrap(),
        "a read of a disconnected app keeps nothing more"
    );
}
