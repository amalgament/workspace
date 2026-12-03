use super::super::connect::{GmailProfile, connect_gmail};
use super::super::store::RefreshOutcome;
use super::super::test::{connect_actor, connection, insert_user};
use super::super::{Toolkit, store};
use super::{Cadence, apply_cadence, cadence_for, claim_due_checks, sweep};
use authentication_service_client::amalgament_credits::PlatformImportCheck;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;
use std::cell::Cell;
use std::time::Duration;
use uuid::Uuid;

#[test]
fn only_an_organization_without_a_purchase_syncs_daily() {
    for metered in [false, true] {
        assert_eq!(
            cadence_for(Some(PlatformImportCheck::NotPurchased), metered),
            Some(Cadence::Daily)
        );
        assert_eq!(
            cadence_for(Some(PlatformImportCheck::Purchased), metered),
            Some(Cadence::Purchased)
        );
        assert_eq!(
            cadence_for(None, metered),
            None,
            "no answer keeps the interval"
        );
    }
}

#[test]
fn outside_the_platform_syncs_daily_only_where_ai_is_metered() {
    assert_eq!(
        cadence_for(Some(PlatformImportCheck::NotLinked), false),
        Some(Cadence::Hourly)
    );
    assert_eq!(
        cadence_for(Some(PlatformImportCheck::NotLinked), true),
        Some(Cadence::Daily)
    );
}

async fn gmail_link(db: &PgPool, email: &str, account: &str) -> Uuid {
    let actor = connect_actor("owner@example.com");
    connect_gmail(
        db,
        &actor,
        &connection(&actor, account, Toolkit::Gmail),
        "cu_1",
        &GmailProfile {
            email: email.into(),
            history_id: "1".into(),
        },
    )
    .await
    .unwrap()
    .link
    .id
}

async fn interval(db: &PgPool, link: Uuid) -> i32 {
    store::schedules_for_user(db, "macro|owner@example.com")
        .await
        .unwrap()
        .into_iter()
        .find(|schedule| schedule.link_id == link)
        .unwrap()
        .interval_seconds
}

async fn wait_secs(db: &PgPool, link: Uuid) -> f64 {
    sqlx::query_scalar!(
        r#"SELECT extract(epoch FROM next_poll_at - now())::float8 AS "wait!"
        FROM email_link_sync_policy WHERE link_id = $1"#,
        link
    )
    .fetch_one(db)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_free_link_syncs_daily_until_a_purchase(db: PgPool) {
    insert_user(&db, &connect_actor("owner@example.com")).await;
    let link = gmail_link(&db, "owner@example.com", "ca_1").await;

    let due = claim_due_checks(&db, 10, Duration::from_secs(3600))
        .await
        .unwrap();
    assert_eq!(due.len(), 1, "a new link is checked on the next pass");
    assert_eq!(due[0].link_id, link);
    assert_eq!(due[0].macro_id, "macro|owner@example.com");
    assert!(
        claim_due_checks(&db, 10, Duration::from_secs(3600))
            .await
            .unwrap()
            .is_empty(),
        "a checked link waits an hour"
    );

    apply_cadence(&db, &[link], Cadence::Daily).await.unwrap();
    assert_eq!(interval(&db, link).await, 86400);
    store::record_poll_success(&db, link).await.unwrap();
    let wait = wait_secs(&db, link).await;
    assert!((86000.0..=86400.0).contains(&wait), "daily, waited {wait}");

    store::record_poll_success(&db, link).await.unwrap();

    apply_cadence(&db, &[link], Cadence::Purchased)
        .await
        .unwrap();
    assert_eq!(interval(&db, link).await, 3600);
    let wait = wait_secs(&db, link).await;
    assert!(
        (3000.0..=3600.0).contains(&wait),
        "the next poll comes within the hour, waited {wait}"
    );
    assert!(
        claim_due_checks(&db, 10, Duration::ZERO)
            .await
            .unwrap()
            .is_empty(),
        "a purchase is never asked again"
    );
    apply_cadence(&db, &[link], Cadence::Daily).await.unwrap();
    assert_eq!(interval(&db, link).await, 3600, "a purchase never reverts");
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_sweep_asks_once_per_owner_and_keeps_the_interval_without_an_answer(db: PgPool) {
    insert_user(&db, &connect_actor("owner@example.com")).await;
    let first = gmail_link(&db, "owner@example.com", "ca_1").await;
    let second = gmail_link(&db, "second@example.com", "ca_2").await;

    let asked = Cell::new(0);
    let not_purchased = |user: String| {
        assert_eq!(user, "macro|owner@example.com");
        asked.set(asked.get() + 1);
        async { Some(PlatformImportCheck::NotPurchased) }
    };
    assert_eq!(sweep(&db, false, not_purchased).await.unwrap(), 2);
    assert_eq!(asked.get(), 1, "one question for both of the owner's links");
    assert_eq!(interval(&db, first).await, 86400);
    assert_eq!(interval(&db, second).await, 86400);

    // An outage keeps the links daily; they are asked again next hour.
    sqlx::query!("UPDATE email_link_sync_policy SET cadence_checked_at = NULL")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(sweep(&db, false, |_| async { None }).await.unwrap(), 2);
    assert_eq!(interval(&db, first).await, 86400);
    assert_eq!(interval(&db, second).await, 86400);
}

/// Lets the next "Refresh now" past the one-minute throttle.
async fn past_the_throttle(db: &PgPool, link: Uuid) {
    sqlx::query!(
        "UPDATE email_link_sync_policy SET last_manual_at = now() - interval '2 minutes' WHERE link_id = $1",
        link
    )
    .execute(db)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_daily_link_gets_three_manual_refreshes_a_day(db: PgPool) {
    insert_user(&db, &connect_actor("owner@example.com")).await;
    let link = gmail_link(&db, "owner@example.com", "ca_1").await;
    apply_cadence(&db, &[link], Cadence::Daily).await.unwrap();

    for _ in 0..3 {
        assert_eq!(
            store::request_refresh(&db, link).await.unwrap(),
            RefreshOutcome::Refreshed
        );
        assert_eq!(
            store::request_refresh(&db, link).await.unwrap(),
            RefreshOutcome::Throttled,
            "the one-minute throttle still applies"
        );
        past_the_throttle(&db, link).await;
    }
    assert_eq!(
        store::request_refresh(&db, link).await.unwrap(),
        RefreshOutcome::DailyLimit
    );

    // At the limit, a check from a few minutes ago is put first in line, so
    // a purchase since then lifts the cadence on the next pass; a check just
    // made is left alone.
    sqlx::query!(
        "UPDATE email_link_sync_policy SET cadence_checked_at = now() WHERE link_id = $1",
        link
    )
    .execute(&db)
    .await
    .unwrap();
    assert_eq!(
        store::request_refresh(&db, link).await.unwrap(),
        RefreshOutcome::DailyLimit
    );
    assert!(cadence_checked_at(&db, link).await.is_some());
    sqlx::query!(
        "UPDATE email_link_sync_policy SET cadence_checked_at = now() - interval '10 minutes' WHERE link_id = $1",
        link
    )
    .execute(&db)
    .await
    .unwrap();
    assert_eq!(
        store::request_refresh(&db, link).await.unwrap(),
        RefreshOutcome::DailyLimit
    );
    assert!(cadence_checked_at(&db, link).await.is_none());

    // The count starts over on the next UTC day.
    sqlx::query!(
        "UPDATE email_link_sync_policy SET manual_refresh_day = manual_refresh_day - 1 WHERE link_id = $1",
        link
    )
    .execute(&db)
    .await
    .unwrap();
    assert_eq!(
        store::request_refresh(&db, link).await.unwrap(),
        RefreshOutcome::Refreshed
    );
    past_the_throttle(&db, link).await;
    assert_eq!(
        store::request_refresh(&db, link).await.unwrap(),
        RefreshOutcome::Refreshed
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_hourly_link_has_only_the_one_minute_throttle(db: PgPool) {
    insert_user(&db, &connect_actor("owner@example.com")).await;
    let link = gmail_link(&db, "owner@example.com", "ca_1").await;
    apply_cadence(&db, &[link], Cadence::Purchased)
        .await
        .unwrap();

    for _ in 0..5 {
        assert_eq!(
            store::request_refresh(&db, link).await.unwrap(),
            RefreshOutcome::Refreshed
        );
        assert_eq!(
            store::request_refresh(&db, link).await.unwrap(),
            RefreshOutcome::Throttled
        );
        past_the_throttle(&db, link).await;
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn refreshing_asks_the_platform_at_most_hourly(db: PgPool) {
    insert_user(&db, &connect_actor("owner@example.com")).await;
    let link = gmail_link(&db, "owner@example.com", "ca_1").await;
    assert_eq!(
        claim_due_checks(&db, 10, Duration::from_secs(3600))
            .await
            .unwrap()
            .len(),
        1
    );
    apply_cadence(&db, &[link], Cadence::Daily).await.unwrap();

    assert_eq!(
        store::request_refresh(&db, link).await.unwrap(),
        RefreshOutcome::Refreshed
    );
    assert!(
        claim_due_checks(&db, 10, Duration::from_secs(3600))
            .await
            .unwrap()
            .is_empty(),
        "a refresh within the hour of a check asks nothing"
    );

    sqlx::query!(
        "UPDATE email_link_sync_policy SET cadence_checked_at = now() - interval '2 hours' WHERE link_id = $1",
        link
    )
    .execute(&db)
    .await
    .unwrap();
    past_the_throttle(&db, link).await;
    assert_eq!(
        store::request_refresh(&db, link).await.unwrap(),
        RefreshOutcome::Refreshed
    );
    let checked = sqlx::query_scalar!(
        "SELECT cadence_checked_at FROM email_link_sync_policy WHERE link_id = $1",
        link
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(
        checked, None,
        "an old check is redone first on the next pass"
    );
}

async fn cadence_checked_at(
    db: &PgPool,
    link: uuid::Uuid,
) -> Option<chrono::DateTime<chrono::Utc>> {
    sqlx::query_scalar!(
        "SELECT cadence_checked_at FROM email_link_sync_policy WHERE link_id = $1",
        link
    )
    .fetch_one(db)
    .await
    .unwrap()
}
