use chrono::TimeZone as _;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use wiremock::{
    Mock, MockServer, Request, Respond, ResponseTemplate,
    matchers::{body_partial_json, method, path},
};

use super::*;

const ORGANIZATION: Uuid = Uuid::from_u128(0x0a90_0000_0000_7000_8000_0000_0000_0001);
const STAFF_PLATFORM_USER: Uuid = Uuid::from_u128(0x5747_ff00_0000_7000_8000_0000_0000_0002);
/// A 2 vCPU / 4 GB / 12 GB agent37 VM: 275,800 nano-dollars a minute.
const MINUTE_COST_NANOS: u64 = 275_800;

/// A platform hold with a fresh reservation id on every reserve, as the
/// platform gives each attempt its own.
struct FreshHold;

impl Respond for FreshHold {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "organizationId": ORGANIZATION,
            "reservationId": Uuid::now_v7(),
            "amountMinor": 1,
            "replayed": false,
        }))
    }
}

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|sandbox-owner@example.invalid".to_owned()).unwrap()
}

fn at(minute: u32, second: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 19, 12, minute, second)
        .unwrap()
}

async fn funding(pool: &PgPool, platform: &MockServer) -> PgSandboxFunding {
    PgSandboxFunding::new(
        pool.clone(),
        Arc::new(AuthServiceClient::new(
            "test-key".to_owned(),
            platform.uri(),
        )),
    )
}

async fn mount_paid_holds(platform: &MockServer, holds: u64) {
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .and(body_partial_json(serde_json::json!({
            // Ten minutes of the VM, and a token bound of one.
            "maxProviderCostMicros": "2758",
            "maxTokens": "1",
        })))
        .respond_with(FreshHold)
        .expect(holds)
        .mount(platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/arm"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"armed": true})))
        .expect(holds)
        .mount(platform)
        .await;
    // Every armed slice is trimmed at once to its own line: its whole cost,
    // as sandbox time (premium), so the hold drops from its standard quote
    // and stops holding a call slot.
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/trim"))
        .and(body_partial_json(serde_json::json!({
            "organizationId": ORGANIZATION,
            "attempt": {
                "inputTokens": "0",
                "cachedInputTokens": "0",
                "outputTokens": "0",
                "providerCostMicros": "2758",
                "model": {"model": "sandbox/time", "chat": false},
            },
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "amountMinor": "1", "trimmed": true, "raised": false,
        })))
        .expect(holds)
        .mount(platform)
        .await;
}

async fn open(
    funding: &PgSandboxFunding,
    user: &MacroUserIdStr<'static>,
) -> Result<Uuid, SandboxFundingError> {
    let run_id = Uuid::now_v7();
    funding
        .open(NewStretch {
            run_id,
            session_id: Uuid::now_v7(),
            user,
            minute_cost_nanos: MINUTE_COST_NANOS,
            slice_minutes: 10,
            at: at(0, 0),
        })
        .await?;
    Ok(run_id)
}

async fn stretch_rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sandbox_time_stretch")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Two slices held, thirteen minutes run: the stretch settles once as one
/// premium message of thirteen minutes' provider cost over both holds, named
/// as sandbox time, and a replay answers the same charge without asking the
/// platform again.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_stretch_settles_its_used_minutes_once(pool: PgPool) {
    let platform = MockServer::start().await;
    mount_paid_holds(&platform, 2).await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/settle"))
        .and(body_partial_json(serde_json::json!({
            "organizationId": ORGANIZATION,
            "message": {
                "tier": "premium",
                "inputTokens": "0",
                "outputTokens": "0",
                // 13 x 275,800 nano-dollars, rounded up to micros.
                "providerCostMicros": "3586",
                "attempts": [
                    {"model": "sandbox/time", "chat": false},
                    {"model": "sandbox/time", "chat": false},
                ],
            },
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "chargedMinor": "2", "replayed": false,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    let funding = funding(&pool, &platform).await;
    let user = owner();
    let run_id = open(&funding, &user).await.unwrap();
    funding.started(run_id, "i-1", at(0, 5)).await.unwrap();
    funding.extend(run_id, 10).await.unwrap();
    funding
        .stop(run_id, at(13, 0), StopReason::Idle, 13)
        .await
        .unwrap();

    assert_eq!(funding.settle(run_id).await.unwrap(), 2);
    assert_eq!(
        funding.settle(run_id).await.unwrap(),
        2,
        "a replay is the first charge"
    );
    platform.verify().await;
}

/// A sandbox that ran past its held time is charged only what was held.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_charge_is_bounded_by_the_holds(pool: PgPool) {
    let platform = MockServer::start().await;
    mount_paid_holds(&platform, 1).await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/settle"))
        .and(body_partial_json(serde_json::json!({
            "message": {"providerCostMicros": "2758"},
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "chargedMinor": "1", "replayed": false,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    let funding = funding(&pool, &platform).await;
    let user = owner();
    let run_id = open(&funding, &user).await.unwrap();
    funding
        .stop(run_id, at(45, 0), StopReason::Orphaned, 45)
        .await
        .unwrap();

    assert_eq!(funding.settle(run_id).await.unwrap(), 1);
    platform.verify().await;
}

/// No credit: the first hold is refused and nothing is stored, so nothing
/// may start.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_refused_first_hold_stores_nothing(pool: PgPool) {
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .respond_with(ResponseTemplate::new(402))
        .expect(1)
        .mount(&platform)
        .await;
    let funding = funding(&pool, &platform).await;
    let user = owner();

    assert!(matches!(
        open(&funding, &user).await,
        Err(SandboxFundingError::OutOfCredit)
    ));
    assert_eq!(stretch_rows(&pool).await, 0);
}

/// An organization that never bought credit with its two calls in flight is
/// refused busy: not out of credit, so the sandbox is not stopped for it;
/// the start fails as unavailable and nothing is stored.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_busy_refusal_is_not_out_of_credit(pool: PgPool) {
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .respond_with(
            ResponseTemplate::new(402).set_body_json(serde_json::json!({"code": "ai_busy"})),
        )
        .expect(1)
        .mount(&platform)
        .await;
    let funding = funding(&pool, &platform).await;
    let user = owner();
    assert!(matches!(
        open(&funding, &user).await,
        Err(SandboxFundingError::Internal(_))
    ));
    assert_eq!(stretch_rows(&pool).await, 0);
}

/// A platform that refuses the trim leaves the slice armed at its quote:
/// the start still goes ahead.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_refused_trim_keeps_the_slice(pool: PgPool) {
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .respond_with(FreshHold)
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/arm"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"armed": true})))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/trim"))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&platform)
        .await;
    let funding = funding(&pool, &platform).await;
    let user = owner();
    let run_id = open(&funding, &user).await.expect("the start goes ahead");
    let armed: bool = sqlx::query_scalar("SELECT armed FROM sandbox_time_slice WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(armed);
}

/// Once stopped, a stretch takes no more time, and a refused extension is
/// out of credit.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_stopped_stretch_is_never_extended(pool: PgPool) {
    let platform = MockServer::start().await;
    mount_paid_holds(&platform, 1).await;
    let funding = funding(&pool, &platform).await;
    let user = owner();
    let run_id = open(&funding, &user).await.unwrap();
    funding
        .stop(run_id, at(3, 0), StopReason::OutOfCredit, 3)
        .await
        .unwrap();

    assert!(matches!(
        funding.extend(run_id, 10).await,
        Err(SandboxFundingError::Stopped)
    ));
    platform.verify().await;
}

/// Listed staff: the platform holds nothing, the staff check confirms the
/// person, the slice is held against their daily cap, and settlement charges
/// nothing while recording the real cost against that cap.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn staff_time_settles_at_zero_against_their_cap(pool: PgPool) {
    let platform = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/reserve"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "unbilled": true,
            "organizationId": ORGANIZATION,
        })))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/staff/check"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "staff": true,
            "platformUserId": STAFF_PLATFORM_USER,
            "dailyCapMicros": "1000000",
        })))
        .expect(1)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/arm"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/internal/amalgament/credits/settle"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&platform)
        .await;
    let funding = funding(&pool, &platform).await;
    let user = owner();
    let run_id = open(&funding, &user).await.unwrap();
    let pending: i64 = sqlx::query_scalar(
        "SELECT pending_ai_micros FROM amalgament_staff_cost_day WHERE platform_user_id = $1",
    )
    .bind(STAFF_PLATFORM_USER)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        pending, 2_758,
        "the slice's maximum is held against the cap"
    );

    funding
        .stop(run_id, at(4, 0), StopReason::Idle, 4)
        .await
        .unwrap();
    assert_eq!(funding.settle(run_id).await.unwrap(), 0);
    let (pending, settled): (i64, i64) = sqlx::query_as(
        "SELECT pending_ai_micros, prepaid_ai_micros FROM amalgament_staff_cost_day WHERE platform_user_id = $1",
    )
    .bind(STAFF_PLATFORM_USER)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((pending, settled), (0, 1_104), "four minutes' real cost");
    platform.verify().await;
}

/// The reconcile scan sees a running stretch no harness has seen lately and
/// a stopped one not yet settled, never a fresh one.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_reconcile_scan_finds_stale_and_stopped_stretches(pool: PgPool) {
    let platform = MockServer::start().await;
    mount_paid_holds(&platform, 3).await;
    let funding = funding(&pool, &platform).await;
    let user = owner();
    let stale = open(&funding, &user).await.unwrap();
    funding.alive(&[stale], at(5, 0)).await.unwrap();
    let stopped = open(&funding, &user).await.unwrap();
    funding
        .stop(stopped, at(2, 0), StopReason::Shutdown, 2)
        .await
        .unwrap();
    let fresh = open(&funding, &user).await.unwrap();
    funding.alive(&[fresh], at(30, 0)).await.unwrap();

    let found: Vec<Uuid> = funding
        .unsettled(at(20, 0), 10)
        .await
        .unwrap()
        .into_iter()
        .map(|stretch| stretch.run_id)
        .collect();
    assert_eq!(found.len(), 2);
    assert!(found.contains(&stale) && found.contains(&stopped));
    let record = funding
        .unsettled(at(20, 0), 10)
        .await
        .unwrap()
        .into_iter()
        .find(|stretch| stretch.run_id == stale)
        .unwrap();
    assert_eq!(record.last_alive_at, at(5, 0));
    assert_eq!(record.funded_minutes, 10);
}

/// The sweeper reads each session's latest stretch: whether it runs, when
/// it last ran, and whether its work was saved when it stopped.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn session_activity_reads_the_latest_stretch(pool: PgPool) {
    let platform = MockServer::start().await;
    mount_paid_holds(&platform, 2).await;
    let funding = funding(&pool, &platform).await;
    let user = owner();
    let session_id = Uuid::now_v7();
    let older = Uuid::now_v7();
    let newer = Uuid::now_v7();
    for (run_id, minute) in [(older, 0), (newer, 20)] {
        funding
            .open(NewStretch {
                run_id,
                session_id,
                user: &user,
                minute_cost_nanos: MINUTE_COST_NANOS,
                slice_minutes: 10,
                at: at(minute, 0),
            })
            .await
            .unwrap();
        funding
            .stop(run_id, at(minute + 5, 0), StopReason::Idle, 5)
            .await
            .unwrap();
    }
    funding.record_work(older, false).await.unwrap();
    funding.record_work(newer, true).await.unwrap();

    let activity = funding
        .session_activity(&[session_id, Uuid::now_v7()])
        .await
        .unwrap();

    assert_eq!(
        activity,
        vec![SessionActivity {
            session_id,
            open: false,
            last_active: at(25, 0),
            work_saved: Some(true),
        }]
    );
}
