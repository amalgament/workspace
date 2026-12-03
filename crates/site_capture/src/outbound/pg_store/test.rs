//! The store on a migrated database.

use chrono::Utc;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;
use uuid::uuid;

use super::*;
use crate::domain::models::{OwnershipProof, PageCapture};

const TEAM_A: Uuid = uuid!("a0000000-0000-0000-0000-00000000000a");
const TEAM_B: Uuid = uuid!("b0000000-0000-0000-0000-00000000000b");

fn capture() -> StoredCapture {
    StoredCapture {
        team_id: TEAM_A,
        user_id: "macro|alice@test.com".to_owned(),
        created_at: Utc::now(),
        capture: SiteCapture {
            id: Uuid::now_v7(),
            url: "https://www.example.com/".to_owned(),
            site: "example.com".to_owned(),
            folder_id: Some("folder".to_owned()),
            proof: OwnershipProof::DnsRecord,
            pages: vec![PageCapture {
                url: "https://www.example.com/".to_owned(),
                title: "Example".to_owned(),
                ..PageCapture::default()
            }],
            assets: Vec::new(),
            inline_svgs: 0,
            notes: Vec::new(),
        },
        documents: vec!["<html></html>".to_owned()],
        shots: vec![
            StoredShot {
                page: 0,
                width: Width::Desktop,
                jpeg: b"desktop".to_vec(),
            },
            StoredShot {
                page: 0,
                width: Width::Phone,
                jpeg: b"phone".to_vec(),
            },
        ],
        stylesheets: vec![(
            "https://www.example.com/a.css".to_owned(),
            "body{}".to_owned(),
        )],
    }
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_capture_reads_back_only_for_its_team(pool: PgPool) {
    let store = PgCaptureStore::new(pool);
    let stored = capture();
    store.save(&stored).await.unwrap();
    let id = stored.capture.id;

    assert_eq!(
        store.report(TEAM_A, id).await.unwrap(),
        Some(stored.capture.clone())
    );
    assert_eq!(store.report(TEAM_B, id).await.unwrap(), None);
    let shot = store
        .shot(TEAM_A, id, 0, Width::Phone)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(shot.jpeg, b"phone");
    assert!(
        store
            .shot(TEAM_B, id, 0, Width::Phone)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .shot(TEAM_A, id, 1, Width::Phone)
            .await
            .unwrap()
            .is_none()
    );
    let full = store.full(TEAM_A, id).await.unwrap().unwrap();
    assert_eq!(full.documents, stored.documents);
    assert_eq!(full.shots, stored.shots);
    assert_eq!(full.stylesheets, stored.stylesheets);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn tokens_are_kept_and_browser_time_adds_up_per_team(pool: PgPool) {
    let store = PgCaptureStore::new(pool);
    let first = store.ownership_token(TEAM_A, "example.com").await.unwrap();
    assert_eq!(
        store.ownership_token(TEAM_A, "example.com").await.unwrap(),
        first
    );
    assert_ne!(
        store.ownership_token(TEAM_B, "example.com").await.unwrap(),
        first
    );

    let hold = store
        .reserve_browser_time(TEAM_A, 120_000, 300_000)
        .await
        .unwrap()
        .expect("room for one");
    store
        .settle_browser_time(
            TEAM_A,
            "macro|alice@test.com",
            BrowserUse::Capture,
            &hold,
            4_000,
        )
        .await
        .unwrap();
    // 4 s used: two more full reservations fit under 300 s, a third does not.
    for _ in 0..2 {
        assert!(
            store
                .reserve_browser_time(TEAM_A, 120_000, 300_000)
                .await
                .unwrap()
                .is_some()
        );
    }
    assert!(
        store
            .reserve_browser_time(TEAM_A, 120_000, 300_000)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .reserve_browser_time(TEAM_B, 120_000, 300_000)
            .await
            .unwrap()
            .is_some(),
        "the limit is per business"
    );

    store
        .log_ownership(&OwnershipLog {
            team_id: TEAM_A,
            user_id: "macro|alice@test.com".to_owned(),
            host: "www.example.com".to_owned(),
            outcome: "refused",
            detail: "not connected".to_owned(),
        })
        .await
        .unwrap();
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn concurrent_reservations_never_pass_the_cap(pool: PgPool) {
    let store = std::sync::Arc::new(PgCaptureStore::new(pool.clone()));
    // Forty renders ask at once for 120 s each against a 600 s day: exactly
    // five may run.
    let asks = (0..40).map(|_| {
        let store = store.clone();
        tokio::spawn(async move { store.reserve_browser_time(TEAM_A, 120_000, 600_000).await })
    });
    let mut granted = 0;
    for ask in futures::future::join_all(asks).await {
        if ask.unwrap().unwrap().is_some() {
            granted += 1;
        }
    }
    assert_eq!(granted, 5);
    let used: i64 = sqlx::query_scalar!(
        r#"SELECT used_ms AS "used!" FROM site_browser_days WHERE team_id = $1"#,
        TEAM_A
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(used, 600_000);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn settling_twice_changes_nothing(pool: PgPool) {
    let store = PgCaptureStore::new(pool.clone());
    let hold = store
        .reserve_browser_time(TEAM_A, 120_000, 600_000)
        .await
        .unwrap()
        .unwrap();
    for _ in 0..2 {
        store
            .settle_browser_time(
                TEAM_A,
                "macro|alice@test.com",
                BrowserUse::Capture,
                &hold,
                5_000,
            )
            .await
            .unwrap();
    }
    let counted: i64 = sqlx::query_scalar!(
        r#"SELECT used_ms AS "used!" FROM site_browser_days WHERE team_id = $1"#,
        TEAM_A
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counted, 5_000);
    let uses: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM site_browser_use WHERE team_id = $1"#,
        TEAM_A
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(uses, 1, "one use recorded however often it is settled");
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../workspace_query/fixtures/workspace.sql")
)]
async fn a_crashed_reservation_is_charged_in_full_and_closed_after_expiry(pool: PgPool) {
    let store = PgCaptureStore::new(pool.clone());
    let crashed = store
        .reserve_browser_time(TEAM_A, 120_000, 300_000)
        .await
        .unwrap()
        .unwrap();
    // Its render never settles; time passes beyond the expiry.
    sqlx::query!(
        "UPDATE site_browser_reservations SET created_at = now() - interval '11 minutes' WHERE id = $1",
        crashed.id
    )
    .execute(&pool)
    .await
    .unwrap();

    // The next reservation closes it at its full amount: it no longer waits
    // to be settled, and it still counts in full.
    let next = store
        .reserve_browser_time(TEAM_A, 120_000, 300_000)
        .await
        .unwrap();
    assert!(next.is_some());
    let closed = sqlx::query!(
        r#"SELECT used_ms, settled_at IS NOT NULL AS "settled!" FROM site_browser_reservations WHERE id = $1"#,
        crashed.id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(closed.settled);
    assert_eq!(closed.used_ms, Some(120_000));
    assert!(
        store
            .reserve_browser_time(TEAM_A, 120_000, 300_000)
            .await
            .unwrap()
            .is_none(),
        "the crashed render's full charge still counts"
    );

    // A late settle of the closed reservation is a no-op.
    store
        .settle_browser_time(
            TEAM_A,
            "macro|alice@test.com",
            BrowserUse::Capture,
            &crashed,
            1_000,
        )
        .await
        .unwrap();
    let counted: i64 = sqlx::query_scalar!(
        r#"SELECT used_ms AS "used!" FROM site_browser_days WHERE team_id = $1"#,
        TEAM_A
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counted, 240_000);
}
