use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;

use chrono::NaiveDate;

use super::*;

fn org() -> PlatformOrgId {
    PlatformOrgId::new(Uuid::from_u128(0xaaaa)).unwrap()
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_allowance_is_granted_up_to_its_size_and_can_be_returned(pool: PgPool) {
    let ledger = PgAgentActionLedger::new(pool);
    let day = day();
    assert_eq!(ledger.take_free(org(), day, 3, 5).await.unwrap(), 3);
    assert_eq!(ledger.take_free(org(), day, 3, 5).await.unwrap(), 2);
    assert_eq!(ledger.take_free(org(), day, 1, 5).await.unwrap(), 0);
    ledger.return_free(org(), day, 2).await.unwrap();
    assert_eq!(ledger.take_free(org(), day, 4, 5).await.unwrap(), 2);
    // Another organization, and another day, have their own allowance.
    let other = PlatformOrgId::new(Uuid::from_u128(0xbbbb)).unwrap();
    assert_eq!(ledger.take_free(other, day, 4, 5).await.unwrap(), 4);
    assert_eq!(
        ledger
            .take_free(org(), day.succ_opt().unwrap(), 4, 5)
            .await
            .unwrap(),
        4
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn concurrent_admissions_never_grant_more_than_the_allowance(pool: PgPool) {
    let ledger = std::sync::Arc::new(PgAgentActionLedger::new(pool));
    let mut tasks = Vec::new();
    for _ in 0..20 {
        let ledger = ledger.clone();
        tasks.push(tokio::spawn(async move {
            ledger.take_free(org(), day(), 1, 10).await.unwrap()
        }));
    }
    let mut granted = 0;
    for task in tasks {
        granted += task.await.unwrap();
    }
    assert_eq!(granted, 10);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn only_the_starting_user_finishes_an_open_action(pool: PgPool) {
    let ledger = PgAgentActionLedger::new(pool.clone());
    let units = ActionUnits {
        writes: 1,
        bulk_units: 0,
        import_units: 0,
        outside_calls: 0,
        outside_premium_calls: 0,
    };
    let failed = ledger
        .record(org(), &user(), "CreateDocument", units, false)
        .await
        .unwrap();
    let other = MacroUserIdStr::try_from("macro|someone-else@example.com".to_owned()).unwrap();
    assert!(
        !ledger.finish(failed, &other, false).await.unwrap(),
        "another user cannot finish it"
    );
    assert!(ledger.finish(failed, &user(), false).await.unwrap());
    assert!(
        !ledger.finish(failed, &user(), false).await.unwrap(),
        "already deleted"
    );

    let settled = ledger
        .record(org(), &user(), "CreateDocument", units, false)
        .await
        .unwrap();
    assert!(
        !ledger.finish(settled, &other, true).await.unwrap(),
        "another user cannot settle it"
    );
    assert!(ledger.finish(settled, &user(), true).await.unwrap());
    assert!(
        !ledger.finish(settled, &user(), true).await.unwrap(),
        "settles once"
    );
    // A settled action cannot be deleted afterwards by reporting a failure.
    assert!(!ledger.finish(settled, &user(), false).await.unwrap());
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|agent@example.com".to_owned()).unwrap()
}

fn day() -> NaiveDate {
    chrono::Utc::now().date_naive()
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn outside_actions_take_the_allowance_then_charge_then_stop_at_the_cap(pool: PgPool) {
    let ledger = PgAgentActionLedger::new(pool);
    let day = day();
    let limits = OutsideLimits {
        free_per_day: 2,
        self_free_before_purchase: 10,
        daily_cap: 4,
        per_run_cap: 100,
        staff_cap_micros: 100_000_000,
    };
    let take = || ledger.take_outside(org(), day, None, limits);
    // Each free call carries the day's free count with it.
    assert_eq!(take().await.unwrap(), OutsideTake::Free { used: 1 });
    assert_eq!(take().await.unwrap(), OutsideTake::Free { used: 2 });
    assert_eq!(take().await.unwrap(), OutsideTake::Charged);
    // A refused free call gives its free unit back but still counted.
    ledger.return_outside_free(org(), day).await.unwrap();
    assert_eq!(take().await.unwrap(), OutsideTake::Free { used: 2 });
    assert_eq!(take().await.unwrap(), OutsideTake::CapReached);
    // Agent writes keep their own allowance.
    assert_eq!(ledger.take_free(org(), day, 3, 5).await.unwrap(), 3);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn concurrent_outside_actions_never_pass_the_cap_or_the_allowance(pool: PgPool) {
    let ledger = std::sync::Arc::new(PgAgentActionLedger::new(pool));
    let mut tasks = Vec::new();
    for _ in 0..30 {
        let ledger = ledger.clone();
        tasks.push(tokio::spawn(async move {
            ledger
                .take_outside(
                    org(),
                    day(),
                    None,
                    OutsideLimits {
                        free_per_day: 5,
                        self_free_before_purchase: 10,
                        daily_cap: 20,
                        per_run_cap: 100,
                        staff_cap_micros: 100_000_000,
                    },
                )
                .await
                .unwrap()
        }));
    }
    let (mut free, mut charged, mut capped) = (0, 0, 0);
    for task in tasks {
        match task.await.unwrap() {
            OutsideTake::Free { .. } => free += 1,
            OutsideTake::Charged => charged += 1,
            OutsideTake::CapReached => capped += 1,
            OutsideTake::RunCapReached => unreachable!("no run"),
        }
    }
    assert_eq!((free, charged, capped), (5, 15, 10));
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_charged_outside_action_is_recorded_with_its_unit(pool: PgPool) {
    let ledger = PgAgentActionLedger::new(pool.clone());
    let units = ActionUnits {
        outside_calls: 1,
        ..Default::default()
    };
    let id = ledger
        .record(org(), &user(), "GMAIL_SEND_EMAIL", units, false)
        .await
        .unwrap();
    let stored = sqlx::query_scalar!(
        "SELECT outside_calls FROM amalgament_agent_action WHERE id = $1",
        id
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored, 1);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_run_stops_at_its_cap_across_concurrent_calls(pool: PgPool) {
    let ledger = std::sync::Arc::new(PgAgentActionLedger::new(pool.clone()));
    let limits = OutsideLimits {
        free_per_day: 50,
        self_free_before_purchase: 10,
        daily_cap: 2_000,
        per_run_cap: 7,
        staff_cap_micros: 100_000_000,
    };
    let run = Uuid::now_v7();
    let mut tasks = Vec::new();
    for _ in 0..20 {
        let ledger = ledger.clone();
        tasks.push(tokio::spawn(async move {
            ledger
                .take_outside(org(), day(), Some(run), limits)
                .await
                .unwrap()
        }));
    }
    let mut over = 0;
    for task in tasks {
        if task.await.unwrap() == OutsideTake::RunCapReached {
            over += 1;
        }
    }
    assert_eq!(over, 13);
    // Another run has its own count; the day counted only the calls taken.
    assert_eq!(
        ledger
            .take_outside(org(), day(), Some(Uuid::now_v7()), limits)
            .await
            .unwrap(),
        OutsideTake::Free { used: 8 }
    );
    let today = sqlx::query_scalar!(
        "SELECT outside_calls FROM amalgament_agent_action_day WHERE platform_org_id = $1 AND day = $2",
        org().as_uuid(),
        day(),
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(today, 8);
}

/// Staff writes count up to the cap and never touch the free allowance.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn staff_writes_count_to_the_cap_apart_from_the_allowance(pool: PgPool) {
    let ledger = PgAgentActionLedger::new(pool.clone());
    let day = day();
    assert!(ledger.take_staff(org(), day, 3, 5).await.unwrap());
    assert!(ledger.take_staff(org(), day, 2, 5).await.unwrap());
    assert!(!ledger.take_staff(org(), day, 1, 5).await.unwrap());
    // A refusal counts nothing, and the free allowance is untouched.
    let (staff, free): (i64, i64) = sqlx::query_as(
        "SELECT staff_writes, free_used FROM amalgament_agent_action_day WHERE platform_org_id = $1 AND day = $2",
    )
    .bind(org().as_uuid())
    .bind(day)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((staff, free), (5, 0));
    assert_eq!(ledger.take_free(org(), day, 2, 5).await.unwrap(), 2);
    // A single request larger than the cap is refused on a fresh day.
    assert!(
        !ledger
            .take_staff(org(), day.succ_opt().unwrap(), 6, 5)
            .await
            .unwrap()
    );
}
