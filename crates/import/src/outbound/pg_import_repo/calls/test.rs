use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;

use uuid::Uuid;

use super::*;
use crate::domain::ports::ImportRepo;

const SETTLED: [RunStatus; 4] = [
    RunStatus::Ready,
    RunStatus::Completed,
    RunStatus::Failed,
    RunStatus::Dismissed,
];

/// Limits in micro-dollars, with every call priced at one: a count.
fn limits(run_ceiling: u64, outside_runs_per_day: u64) -> CallLimits {
    CallLimits {
        price: 1,
        run_ceiling,
        outside_runs_per_day,
        org_per_day: 1_000,
        free: None,
        purchased: false,
    }
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|owner@example.com".to_owned()).unwrap()
}

async fn settle(pool: &PgPool, source: ImportSource) {
    sqlx::query("UPDATE import_run SET status = 'completed' WHERE user_id = $1 AND source = $2")
        .bind(user().as_ref())
        .bind(source.as_ref())
        .execute(pool)
        .await
        .unwrap();
}

async fn run_state(pool: &PgPool, source: ImportSource) -> (String, Option<String>, i64) {
    sqlx::query_as(
        "SELECT status::text, error, spent_micros FROM import_run WHERE user_id = $1 AND source = $2",
    )
    .bind(user().as_ref())
    .bind(source.as_ref())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Starts are capped per app per day; a run that is already going uses no
/// start, and a start over the cap leaves the last run as it was.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn starts_are_capped_per_app_and_only_real_starts_count(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let hubspot = ImportSource::Hubspot;

    assert_eq!(
        repo.start_capped_run(&user(), hubspot, &SETTLED, 2)
            .await
            .unwrap(),
        RunStart::Started
    );
    // Already running: refused, and no start is used.
    assert_eq!(
        repo.start_capped_run(&user(), hubspot, &SETTLED, 2)
            .await
            .unwrap(),
        RunStart::Busy
    );
    settle(&pool, hubspot).await;
    assert_eq!(
        repo.start_capped_run(&user(), hubspot, &SETTLED, 2)
            .await
            .unwrap(),
        RunStart::Started
    );
    settle(&pool, hubspot).await;
    assert_eq!(
        repo.start_capped_run(&user(), hubspot, &SETTLED, 2)
            .await
            .unwrap(),
        RunStart::StartsUsed
    );
    // The refused start rolled back: the run is still the settled one.
    assert_eq!(run_state(&pool, hubspot).await.0, "completed");
    // Another app has its own starts.
    assert_eq!(
        repo.start_capped_run(&user(), ImportSource::Asana, &SETTLED, 2)
            .await
            .unwrap(),
        RunStart::Started
    );
}

/// A run's calls stop at its ceiling: the call past it fails the run with
/// plain text, later calls stay refused, and a new run starts from zero.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_run_stops_at_its_call_ceiling_and_a_new_run_resets_it(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let source = ImportSource::Gohighlevel;
    repo.start_capped_run(&user(), source, &SETTLED, 3)
        .await
        .unwrap();

    assert_eq!(
        repo.count_call(&user(), source, limits(2, 100))
            .await
            .unwrap(),
        ImportCall::Allowed
    );
    assert_eq!(
        repo.count_call(&user(), source, limits(2, 100))
            .await
            .unwrap(),
        ImportCall::Allowed
    );
    assert_eq!(
        repo.count_call(&user(), source, limits(2, 100))
            .await
            .unwrap(),
        ImportCall::CeilingReached
    );
    let (status, error, calls) = run_state(&pool, source).await;
    assert_eq!(status, "failed");
    assert_eq!(error.as_deref(), Some(CALL_CEILING_REACHED));
    assert_eq!(calls, 2);
    // The failed run is no longer active, but its calls stay refused.
    assert_eq!(
        repo.count_call(&user(), source, limits(2, 100))
            .await
            .unwrap(),
        ImportCall::CeilingReached
    );

    repo.start_capped_run(&user(), source, &SETTLED, 3)
        .await
        .unwrap();
    assert_eq!(run_state(&pool, source).await.2, 0);
    assert_eq!(
        repo.count_call(&user(), source, limits(2, 100))
            .await
            .unwrap(),
        ImportCall::Allowed
    );
}

/// Calls outside a run (a single page import, a connection check) are
/// counted daily with every other import call but never toward a run, and
/// stop at their own daily cap, which a run's calls do not use.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn calls_are_counted_daily_and_outside_a_run_are_allowed(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let source = ImportSource::Salesforce;

    assert_eq!(
        repo.count_call(&user(), source, limits(1, 100))
            .await
            .unwrap(),
        ImportCall::Allowed
    );
    assert_eq!(
        repo.count_call(&user(), source, limits(1, 100))
            .await
            .unwrap(),
        ImportCall::Allowed
    );
    repo.start_capped_run(&user(), source, &SETTLED, 3)
        .await
        .unwrap();
    assert_eq!(
        repo.count_call(&user(), source, limits(1, 100))
            .await
            .unwrap(),
        ImportCall::Allowed
    );
    let (calls, starts): (i64, i64) = sqlx::query_as(
        "SELECT calls, starts FROM import_calls_daily WHERE user_id = $1 AND toolkit = $2",
    )
    .bind(user().as_ref())
    .bind(source.as_ref())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((calls, starts), (3, 1));

    // Outside runs, the cap is 2 a day here: the two above used it.
    settle(&pool, source).await;
    assert_eq!(
        repo.count_call(&user(), source, limits(1000, 2))
            .await
            .unwrap(),
        ImportCall::DailyCapReached
    );
}

async fn teammate(pool: &PgPool, team: Uuid, label: &str) -> MacroUserIdStr<'static> {
    let email = format!("{label}@example.com");
    let user_id = format!("macro|{email}");
    sqlx::query(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $3, $2)",
    )
    .bind(Uuid::now_v7())
    .bind(label)
    .bind(&email)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO "User" (id, email, macro_user_id)
                   SELECT $1, $2, id FROM macro_user WHERE email = $2"#,
    )
    .bind(&user_id)
    .bind(&email)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO team (id, name, owner_id) VALUES ($1, 'Calls', $2) ON CONFLICT (id) DO NOTHING")
        .bind(team)
        .bind(&user_id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO team_user (user_id, team_id, team_role) VALUES ($1, $2, 'admin')")
        .bind(&user_id)
        .bind(team)
        .execute(pool)
        .await
        .unwrap();
    MacroUserIdStr::try_from(user_id).unwrap()
}

/// An organization's calls stop at its daily ceiling across apps and
/// people, refused calls never use it up, and another organization (or a
/// person with no team) is not affected.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_organization_stops_at_its_daily_ceiling(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let team = Uuid::now_v7();
    let ana = teammate(&pool, team, "ana").await;
    let ben = teammate(&pool, team, "ben").await;
    let org = |run_ceiling| CallLimits {
        price: 1,
        run_ceiling,
        outside_runs_per_day: 100,
        org_per_day: 3,
        free: None,
        purchased: false,
    };

    // A run that stops at its own ceiling: its refused call is not counted.
    repo.start_capped_run(&ana, ImportSource::Hubspot, &SETTLED, 3)
        .await
        .unwrap();
    assert_eq!(
        repo.count_call(&ana, ImportSource::Hubspot, org(1))
            .await
            .unwrap(),
        ImportCall::Allowed
    );
    assert_eq!(
        repo.count_call(&ana, ImportSource::Hubspot, org(1))
            .await
            .unwrap(),
        ImportCall::CeilingReached
    );
    // Two more, from another app and a teammate, fill the team's day.
    assert_eq!(
        repo.count_call(&ana, ImportSource::Asana, org(10))
            .await
            .unwrap(),
        ImportCall::Allowed
    );
    assert_eq!(
        repo.count_call(&ben, ImportSource::Notion, org(10))
            .await
            .unwrap(),
        ImportCall::Allowed
    );
    assert_eq!(
        repo.count_call(&ben, ImportSource::Trello, org(10))
            .await
            .unwrap(),
        ImportCall::OrgCapReached
    );
    repo.start_capped_run(&ben, ImportSource::Jira, &SETTLED, 3)
        .await
        .unwrap();
    assert_eq!(
        repo.count_call(&ben, ImportSource::Jira, org(10))
            .await
            .unwrap(),
        ImportCall::OrgCapReached
    );
    // A refused call took nothing from the run.
    let calls: i64 = sqlx::query_scalar(
        "SELECT spent_micros FROM import_run WHERE user_id = $1 AND source = 'jira'",
    )
    .bind(ben.as_ref())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(calls, 0);

    // A person with no team is their own organization.
    assert_eq!(
        repo.count_call(&user(), ImportSource::Trello, org(10))
            .await
            .unwrap(),
        ImportCall::Allowed
    );
}

/// Once all imports together passed today's spend, an organization that
/// never bought credits is stopped outright, with room left in its free
/// allowance; one that bought goes on (it is only alerted).
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_all_orgs_trip_stops_only_organizations_that_never_bought(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let source = ImportSource::Hubspot;
    let free = CallLimits {
        price: 1,
        run_ceiling: 100,
        outside_runs_per_day: 100,
        org_per_day: 1_000,
        free: Some(50),
        purchased: false,
    };
    let bought = CallLimits {
        purchased: true,
        free: None,
        ..free
    };
    repo.start_capped_run(&user(), source, &SETTLED, 10)
        .await
        .unwrap();
    assert_eq!(
        repo.count_call(&user(), source, free).await.unwrap(),
        ImportCall::Allowed
    );
    sqlx::query(
        "INSERT INTO import_all_orgs_trips (day, calls, spent_micros)
         VALUES ((NOW() AT TIME ZONE 'utc')::date, 1, 1)",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        repo.count_call(&user(), source, free).await.unwrap(),
        ImportCall::FreeAllowanceUsed
    );
    repo.start_capped_run(&user(), source, &SETTLED, 10)
        .await
        .unwrap();
    assert_eq!(
        repo.count_call(&user(), source, bought).await.unwrap(),
        ImportCall::Allowed
    );
}

/// An organization that never bought credits stops at its free allowance:
/// a run in progress fails saying to buy credits, the refusal is not counted,
/// and the same organization runs on once it is treated as having bought.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_free_allowance_stops_imports_until_credits_are_bought(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let source = ImportSource::Hubspot;
    let free = |free| CallLimits {
        price: 1,
        run_ceiling: 100,
        outside_runs_per_day: 100,
        org_per_day: 1_000,
        free,
        purchased: false,
    };
    let bought = CallLimits {
        purchased: true,
        ..free(None)
    };
    repo.start_capped_run(&user(), source, &SETTLED, 3)
        .await
        .unwrap();
    assert_eq!(
        repo.count_call(&user(), source, free(Some(2)))
            .await
            .unwrap(),
        ImportCall::Allowed
    );
    assert_eq!(
        repo.count_call(&user(), source, free(Some(2)))
            .await
            .unwrap(),
        ImportCall::Allowed
    );
    assert_eq!(
        repo.count_call(&user(), source, free(Some(2)))
            .await
            .unwrap(),
        ImportCall::FreeAllowanceUsed
    );
    let (status, error, calls) = run_state(&pool, source).await;
    assert_eq!(
        (status.as_str(), error.as_deref(), calls),
        ("failed", Some(FREE_IMPORTS_USED), 2)
    );
    // A purchase lifts the allowance; the next run goes on.
    repo.start_capped_run(&user(), source, &SETTLED, 3)
        .await
        .unwrap();
    assert_eq!(
        repo.count_call(&user(), source, bought).await.unwrap(),
        ImportCall::Allowed
    );
    // Once seen, the purchase is remembered: while the platform cannot be
    // asked (the free allowance in the limits again), imports go on.
    for _ in 0..2 {
        assert_eq!(
            repo.count_call(&user(), source, free(Some(2)))
                .await
                .unwrap(),
            ImportCall::Allowed
        );
    }
    // The free allowance is not an internal limit: nothing is recorded.
    let trips: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM import_limit_trips")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(trips, 0);
}

/// Internal limits that trip are recorded once per day, account, app and
/// limit, starts included.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn tripped_limits_are_recorded_once(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let source = ImportSource::Asana;
    repo.start_capped_run(&user(), source, &SETTLED, 1)
        .await
        .unwrap();
    for _ in 0..3 {
        repo.count_call(&user(), source, limits(0, 100))
            .await
            .unwrap();
    }
    settle(&pool, source).await;
    for _ in 0..2 {
        assert_eq!(
            repo.start_capped_run(&user(), source, &SETTLED, 1)
                .await
                .unwrap(),
            RunStart::StartsUsed
        );
    }
    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM import_limit_trips WHERE account = $1 AND source = 'asana' ORDER BY kind",
    )
    .bind(user().as_ref())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(kinds, vec!["run_ceiling", "starts"]);
}

/// The sweeper's check records a day once all imports pass the tripwire.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn all_orgs_passing_the_tripwire_is_recorded_once(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    for _ in 0..3 {
        repo.count_call(&user(), ImportSource::Trello, limits(10, 100))
            .await
            .unwrap();
    }
    repo.check_all_orgs_calls(3).await.unwrap();
    let none: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM import_all_orgs_trips")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(none, 0);
    repo.count_call(&user(), ImportSource::Trello, limits(10, 100))
        .await
        .unwrap();
    repo.check_all_orgs_calls(3).await.unwrap();
    repo.check_all_orgs_calls(3).await.unwrap();
    let recorded: Vec<i64> = sqlx::query_scalar("SELECT calls FROM import_all_orgs_trips")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(recorded, vec![4]);
}

/// Trips wait to be sent until marked; the all-organizations tripwire comes
/// with its count and no person.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn trips_wait_to_be_sent_until_marked(pool: PgPool) {
    use crate::domain::models::calls::LimitKind;
    let repo = PgImportRepo::new(pool.clone());
    repo.start_capped_run(&user(), ImportSource::Close, &SETTLED, 3)
        .await
        .unwrap();
    repo.count_call(&user(), ImportSource::Close, limits(0, 100))
        .await
        .unwrap();
    for _ in 0..2 {
        repo.count_call(&user(), ImportSource::Monday, limits(10, 100))
            .await
            .unwrap();
    }
    repo.check_all_orgs_calls(1).await.unwrap();

    let trips = repo.unalerted_limit_trips(10).await.unwrap();
    assert_eq!(trips.len(), 2);
    assert_eq!(trips[0].kind, LimitKind::RunCeiling);
    let by = trips[0].by.as_ref().unwrap();
    assert_eq!(
        (by.user.as_str(), by.account.as_str(), by.source),
        (user().as_ref(), user().as_ref(), ImportSource::Close)
    );
    assert_eq!(
        (trips[1].kind, trips[1].by.clone(), trips[1].calls),
        (LimitKind::AllOrgsDay, None, Some(2))
    );

    repo.mark_limit_trip_alerted(&trips[0]).await.unwrap();
    assert_eq!(
        repo.unalerted_limit_trips(10).await.unwrap(),
        vec![trips[1].clone()]
    );
    repo.mark_limit_trip_alerted(&trips[1]).await.unwrap();
    assert!(repo.unalerted_limit_trips(10).await.unwrap().is_empty());
}

/// Answers each trip from a script, recording the ones it was given.
struct Alerts {
    rejected_first: std::sync::atomic::AtomicUsize,
    seen: std::sync::Mutex<Vec<crate::domain::models::calls::LimitTrip>>,
}

impl crate::domain::ports::LimitAlerts for Alerts {
    fn alert<'a>(
        &'a self,
        trip: &'a crate::domain::models::calls::LimitTrip,
    ) -> futures::future::BoxFuture<'a, crate::domain::models::calls::AlertOutcome> {
        use crate::domain::models::calls::AlertOutcome;
        use std::sync::atomic::Ordering;
        self.seen.lock().unwrap().push(trip.clone());
        let left = self.rejected_first.load(Ordering::SeqCst);
        let outcome = if left > 0 {
            self.rejected_first.store(left - 1, Ordering::SeqCst);
            AlertOutcome::Rejected
        } else {
            AlertOutcome::Delivered
        };
        Box::pin(async move { outcome })
    }
}

/// Trips the platform refuses are marked done, so they never hold up the
/// ones behind them: a full batch of refusals, then a good trip, sent on the
/// next pass.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn refused_alerts_never_hold_up_the_ones_behind_them(pool: PgPool) {
    use crate::domain::service::limit_alerts::{BATCH, send};
    let repo = PgImportRepo::new(pool.clone());
    for n in 0..=BATCH {
        sqlx::query(
            "INSERT INTO import_limit_trips (day, account, source, kind, user_id, tripped_at)
             VALUES (CURRENT_DATE, $1, 'asana', 'starts', $1, NOW() + $2 * INTERVAL '1 second')",
        )
        .bind(format!("macro|person{n}@example.com"))
        .bind(f64::from(n))
        .execute(&pool)
        .await
        .unwrap();
    }
    let alerts = Alerts {
        rejected_first: std::sync::atomic::AtomicUsize::new(BATCH as usize),
        seen: std::sync::Mutex::new(Vec::new()),
    };
    send(&repo, &alerts).await;
    assert_eq!(alerts.seen.lock().unwrap().len(), BATCH as usize);
    send(&repo, &alerts).await;
    let seen = alerts.seen.lock().unwrap();
    assert_eq!(seen.len(), BATCH as usize + 1);
    assert_eq!(
        seen.last().unwrap().by.as_ref().unwrap().user,
        format!("macro|person{BATCH}@example.com")
    );
    assert!(repo.unalerted_limit_trips(50).await.unwrap().is_empty());
}

/// Every counter adds the call's price: an expensive app reaches the same
/// dollar ceiling in fewer calls, and the day's spend is kept beside its calls.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_expensive_app_reaches_the_same_ceiling_in_fewer_calls(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    let priced = |price| CallLimits {
        price,
        run_ceiling: 30,
        outside_runs_per_day: 1_000,
        org_per_day: 1_000,
        free: None,
        purchased: false,
    };
    repo.start_capped_run(&user(), ImportSource::Salesforce, &SETTLED, 3)
        .await
        .unwrap();
    repo.start_capped_run(&user(), ImportSource::Asana, &SETTLED, 3)
        .await
        .unwrap();
    let mut salesforce = 0;
    while repo
        .count_call(&user(), ImportSource::Salesforce, priced(10))
        .await
        .unwrap()
        == ImportCall::Allowed
    {
        salesforce += 1;
    }
    let mut asana = 0;
    while repo
        .count_call(&user(), ImportSource::Asana, priced(1))
        .await
        .unwrap()
        == ImportCall::Allowed
    {
        asana += 1;
    }
    assert_eq!((salesforce, asana), (3, 30));
    let (calls, spent): (i64, i64) = sqlx::query_as(
        "SELECT calls, spent_micros FROM import_calls_daily WHERE user_id = $1 AND toolkit = 'salesforce'",
    )
    .bind(user().as_ref())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((calls, spent), (3, 30));
    let org: i64 =
        sqlx::query_scalar("SELECT spent_micros FROM import_org_spend_daily WHERE account = $1")
            .bind(user().as_ref())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(org, 60);
}

/// Total traffic across organizations never stops an import: past the
/// all-organizations tripwire the day is recorded (for an email), and every
/// call that the per-run, per-organization and free limits allow still goes.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn traffic_across_organizations_never_stops_an_import(pool: PgPool) {
    let repo = PgImportRepo::new(pool.clone());
    for _ in 0..5 {
        assert_eq!(
            repo.count_call(&user(), ImportSource::Trello, limits(1_000, 1_000))
                .await
                .unwrap(),
            ImportCall::Allowed
        );
    }
    repo.check_all_orgs_calls(1).await.unwrap();
    let tripped: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM import_all_orgs_trips")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tripped, 1);
    let other = MacroUserIdStr::try_from("macro|someone-else@example.com".to_owned()).unwrap();
    repo.start_capped_run(&other, ImportSource::Hubspot, &SETTLED, 3)
        .await
        .unwrap();
    for _ in 0..5 {
        assert_eq!(
            repo.count_call(&other, ImportSource::Hubspot, limits(1_000, 1_000))
                .await
                .unwrap(),
            ImportCall::Allowed
        );
        assert_eq!(
            repo.count_call(&user(), ImportSource::Trello, limits(1_000, 1_000))
                .await
                .unwrap(),
            ImportCall::Allowed
        );
    }
}

/// The month's managed calls (proxy calls plus outside actions) are recorded
/// once at 50% and once at 80% of the month's allowance, and wait to be sent.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn managed_calls_are_recorded_once_at_each_level(pool: PgPool) {
    use crate::domain::models::calls::LimitKind;
    let repo = PgImportRepo::new(pool.clone());
    let add = |calls: i64, purpose: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO composio_proxy_usage_daily (day, link_id, toolkit, purpose, calls)
                 VALUES ((NOW() AT TIME ZONE 'utc')::date, NULL, 'gmail', $2, $1)",
            )
            .bind(calls)
            .bind(purpose)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    add(40, "poll").await;
    repo.check_managed_calls(100).await.unwrap();
    assert!(repo.unalerted_limit_trips(10).await.unwrap().is_empty());
    add(10, "import").await;
    repo.check_managed_calls(100).await.unwrap();
    repo.check_managed_calls(100).await.unwrap();
    add(30, "send").await;
    repo.check_managed_calls(100).await.unwrap();
    let trips = repo.unalerted_limit_trips(10).await.unwrap();
    let kinds: Vec<_> = trips.iter().map(|trip| (trip.kind, trip.calls)).collect();
    assert_eq!(
        kinds,
        vec![
            (LimitKind::ManagedCalls50, Some(50)),
            (LimitKind::ManagedCalls80, Some(80))
        ]
    );
    for trip in &trips {
        repo.mark_limit_trip_alerted(trip).await.unwrap();
    }
    assert!(repo.unalerted_limit_trips(10).await.unwrap().is_empty());
}

/// A staff support seat on a client's team counts its import calls against
/// itself, never the client's team: support spends none of the client's
/// allowances.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_support_seat_counts_against_itself_not_the_team(pool: PgPool) {
    let team = Uuid::now_v7();
    let member = teammate(&pool, team, "member").await;
    let seat = teammate(&pool, team, "support-seat").await;
    sqlx::query(
        "INSERT INTO amalgament_staff_seat (platform_user_id, platform_org_id, macro_user_id) VALUES ($1, $2, $3)",
    )
    .bind(Uuid::now_v7())
    .bind(Uuid::now_v7())
    .bind(seat.as_ref())
    .execute(&pool)
    .await
    .unwrap();
    let account = |user: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(&format!("SELECT {ACCOUNT}"))
                .bind(user)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    assert_eq!(account(member.as_ref().to_owned()).await, team.to_string());
    assert_eq!(account(seat.as_ref().to_owned()).await, seat.as_ref());
}
