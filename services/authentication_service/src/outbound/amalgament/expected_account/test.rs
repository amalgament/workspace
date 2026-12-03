use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;
use uuid::Uuid;

use super::*;

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_announcement_admits_its_own_account_once(pool: PgPool) {
    let id = Uuid::now_v7();
    announce(&pool, id, "Jane@Example.com").await.unwrap();
    // Another id, or another address, is not admitted.
    assert!(
        !claim(&pool, Uuid::now_v7(), "jane@example.com")
            .await
            .unwrap()
    );
    assert!(!claim(&pool, id, "other@example.com").await.unwrap());
    assert!(claim(&pool, id, "JANE@example.com").await.unwrap());
    assert!(!claim(&pool, id, "jane@example.com").await.unwrap());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_stale_announcement_admits_nothing(pool: PgPool) {
    let id = Uuid::now_v7();
    announce(&pool, id, "jane@example.com").await.unwrap();
    sqlx::query!(
        "UPDATE amalgament_expected_account SET expected_at = now() - interval '16 minutes'"
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(!claim(&pool, id, "jane@example.com").await.unwrap());
}
