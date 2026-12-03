use std::sync::Mutex;

use macro_db_migrator::MACRO_DB_MIGRATIONS;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

use super::*;

const ORGANIZATION: Uuid = Uuid::from_u128(0x0a9a_0000_0000_7000_8000_0000_0000_0050);

/// A platform keeping one organization's balance and holds by its rules for
/// research at cost: a hold is the batch's worst case in whole cents,
/// refused (402) past the balance; a trim only lowers; settlement charges
/// the message's cost, rounded up once, which its holds must cover; every
/// request names the research model.
#[derive(Default)]
struct Ledger {
    balance: u64,
    holds: BTreeMap<String, u64>,
    most_held: u64,
    settled_messages: Vec<String>,
    released: u32,
    trimmed: u32,
    reserves: u32,
}

impl Ledger {
    fn held(&self) -> u64 {
        self.holds.values().sum()
    }
}

struct Platform(Arc<Mutex<Ledger>>);

fn cents(micros: u64) -> u64 {
    micros.div_ceil(10_000).max(1)
}

impl wiremock::Respond for Platform {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        let micros = |value: &serde_json::Value| value.as_str().unwrap().parse::<u64>().unwrap();
        let mut ledger = self.0.lock().unwrap();
        match request.url.path() {
            "/internal/amalgament/credits/reserve" => {
                assert_eq!(
                    body["model"], RESEARCH_MODEL,
                    "a research hold names its model"
                );
                ledger.reserves += 1;
                let amount = cents(micros(&body["maxProviderCostMicros"]));
                if ledger.held() + amount > ledger.balance {
                    return ResponseTemplate::new(402);
                }
                let id = Uuid::now_v7().to_string();
                ledger.holds.insert(id.clone(), amount);
                let held = ledger.held();
                ledger.most_held = ledger.most_held.max(held);
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "organizationId": ORGANIZATION, "reservationId": id,
                    "amountMinor": amount, "replayed": false,
                }))
            }
            "/internal/amalgament/credits/arm" => {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"armed": true}))
            }
            "/internal/amalgament/credits/trim" => {
                assert_eq!(body["attempt"]["model"]["model"], RESEARCH_MODEL);
                let target = cents(micros(&body["attempt"]["providerCostMicros"]));
                let id = body["reservationId"].as_str().unwrap().to_owned();
                let amount = ledger.holds.get_mut(&id).unwrap();
                let trimmed = target < *amount;
                if trimmed {
                    *amount = target;
                }
                let amount = *amount;
                if trimmed {
                    ledger.trimmed += 1;
                }
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "amountMinor": amount.to_string(), "trimmed": trimmed,
                }))
            }
            "/internal/amalgament/credits/release" => {
                ledger.holds.remove(body["reservationId"].as_str().unwrap());
                ledger.released += 1;
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"released": true}))
            }
            "/internal/amalgament/credits/settle" => {
                for attempt in body["message"]["attempts"].as_array().unwrap() {
                    assert_eq!(attempt["model"], RESEARCH_MODEL);
                }
                let cost = micros(&body["message"]["providerCostMicros"]);
                let price = cost.div_ceil(10_000);
                let mut covered = 0;
                for id in body["reservationIds"].as_array().unwrap() {
                    covered += ledger.holds.remove(id.as_str().unwrap()).unwrap();
                }
                assert!(covered >= price, "holds {covered} cover the price {price}");
                ledger.balance -= price;
                ledger
                    .settled_messages
                    .push(body["messageId"].as_str().unwrap().to_owned());
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "chargedMinor": price.to_string(), "replayed": false,
                }))
            }
            _ => ResponseTemplate::new(404),
        }
    }
}

struct Run {
    funding: PgResearchFunding,
    ledger: Arc<Mutex<Ledger>>,
    run_id: Uuid,
    team_id: Uuid,
    _platform: MockServer,
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|research@example.invalid".to_owned()).unwrap()
}

const LIMITS: ResearchLimits = ResearchLimits {
    run_micros: 2_000_000,
    team_day_micros: 10_000_000,
};

async fn start(pool: &PgPool, balance: u64, team_id: Uuid) -> Run {
    let platform = MockServer::start().await;
    let ledger = Arc::new(Mutex::new(Ledger {
        balance,
        ..Ledger::default()
    }));
    Mock::given(method("POST"))
        .respond_with(Platform(ledger.clone()))
        .mount(&platform)
        .await;
    let funding = PgResearchFunding::new(
        pool.clone(),
        Arc::new(AuthServiceClient::new(
            "test-key".to_owned(),
            platform.uri(),
        )),
    );
    let run_id = Uuid::now_v7();
    let owner = user();
    funding
        .open_run(NewResearchRun {
            run_id,
            team_id,
            user: &owner,
        })
        .await
        .unwrap();
    Run {
        funding,
        ledger,
        run_id,
        team_id,
        _platform: platform,
    }
}

/// A run of 1,000 calls in batches of 10 on a $5 balance: every batch held
/// at its $0.05 worst case, trimmed to its cost, the run rolled over to a
/// second message at the attempt limit and charged at cost, rounded up once
/// per message.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_thousand_call_run_settles_at_cost_on_a_small_balance(pool: PgPool) {
    let run = start(&pool, 500, Uuid::now_v7()).await;
    for _ in 0..100 {
        let batch = run
            .funding
            .hold(run.run_id, 10, 50_000, LIMITS)
            .await
            .unwrap();
        // Ten calls at $0.0004 report $0.004; the $0.001-a-call floor makes it $0.01.
        run.funding
            .finish(batch, BatchOutcome::Reported(4_000))
            .await
            .unwrap();
    }
    {
        let ledger = run.ledger.lock().unwrap();
        assert_eq!(ledger.trimmed, 100);
        assert!(ledger.most_held <= 99 + 5, "held {}", ledger.most_held);
    }
    assert_eq!(run.funding.spent(run.run_id).await.unwrap(), 1_000_000);
    let charged = run.funding.settle(run.run_id).await.unwrap();
    // $1.00 of cost at cost: 100 credits, no fee or margin.
    assert_eq!(charged, 100);
    assert_eq!(run.funding.settle(run.run_id).await.unwrap(), 100);
    let ledger = run.ledger.lock().unwrap();
    assert_eq!(ledger.held(), 0);
    assert_eq!(ledger.balance, 400);
    assert_eq!(ledger.settled_messages.len(), 1);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_run_rolls_over_to_a_new_message_at_the_attempt_limit(pool: PgPool) {
    let run = start(&pool, 100_000, Uuid::now_v7()).await;
    let limits = ResearchLimits {
        run_micros: u64::MAX,
        team_day_micros: u64::MAX,
    };
    for _ in 0..(MAX_MESSAGE_ATTEMPTS + 3) {
        let batch = run
            .funding
            .hold(run.run_id, 1, 10_000, limits)
            .await
            .unwrap();
        run.funding
            .finish(batch, BatchOutcome::Reported(1_500))
            .await
            .unwrap();
    }
    let charged = run.funding.settle(run.run_id).await.unwrap();
    let ledger = run.ledger.lock().unwrap();
    // Two messages, each a different id, each rounded up once.
    assert_eq!(ledger.settled_messages.len(), 2);
    assert_ne!(ledger.settled_messages[0], ledger.settled_messages[1]);
    let first = (MAX_MESSAGE_ATTEMPTS as u64 * 1_500).div_ceil(10_000);
    let second = (3_u64 * 1_500).div_ceil(10_000);
    assert_eq!(charged, first + second);
    assert_eq!(ledger.held(), 0);
}

/// A run stops at its limit and a team at its daily limit, holding nothing
/// for the refused batch; a closed run takes no more.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn holds_stop_at_the_run_and_daily_limits(pool: PgPool) {
    let team = Uuid::now_v7();
    let run = start(&pool, 10_000, team).await;
    // $2 a run: 39 batches at $0.05 then one more fits, the next does not.
    for _ in 0..40 {
        run.funding
            .hold(run.run_id, 1, 50_000, LIMITS)
            .await
            .unwrap();
    }
    assert!(matches!(
        run.funding.hold(run.run_id, 1, 50_000, LIMITS).await,
        Err(ResearchFundingError::RunLimit)
    ));
    // Reported batches count at their cost, so a cheap run is not stopped early.
    let cheap = start(&pool, 10_000, Uuid::now_v7()).await;
    for _ in 0..100 {
        let batch = cheap
            .funding
            .hold(cheap.run_id, 1, 50_000, LIMITS)
            .await
            .unwrap();
        cheap
            .funding
            .finish(batch, BatchOutcome::Reported(0))
            .await
            .unwrap();
    }
    // The team's daily limit spans runs: $2 here already, $10 a day.
    let small = ResearchLimits {
        run_micros: 10_000_000,
        team_day_micros: 2_050_000,
    };
    let second = Run {
        run_id: Uuid::now_v7(),
        ..start(&pool, 10_000, team).await
    };
    let owner = user();
    second
        .funding
        .open_run(NewResearchRun {
            run_id: second.run_id,
            team_id: second.team_id,
            user: &owner,
        })
        .await
        .unwrap();
    second
        .funding
        .hold(second.run_id, 1, 50_000, small)
        .await
        .unwrap();
    assert!(matches!(
        second.funding.hold(second.run_id, 1, 50_000, small).await,
        Err(ResearchFundingError::DayLimit)
    ));
    run.funding.settle(run.run_id).await.unwrap();
    assert!(matches!(
        run.funding.hold(run.run_id, 1, 50_000, LIMITS).await,
        Err(ResearchFundingError::Closed)
    ));
}

/// A run that dies mid-way settles from what it left: finished batches at
/// their cost, a batch whose calls may have gone out at its worst case, a
/// batch proven unsent and one never armed released, nothing left held.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_run_that_dies_settles_what_it_spent_and_releases_the_rest(pool: PgPool) {
    let run = start(&pool, 1_000, Uuid::now_v7()).await;
    let finished = run
        .funding
        .hold(run.run_id, 5, 50_000, LIMITS)
        .await
        .unwrap();
    run.funding
        .finish(finished, BatchOutcome::Reported(12_000))
        .await
        .unwrap();
    // Calls out, no report: charged its worst case.
    let unknown = run
        .funding
        .hold(run.run_id, 5, 30_000, LIMITS)
        .await
        .unwrap();
    run.funding
        .finish(unknown, BatchOutcome::Unknown)
        .await
        .unwrap();
    // Proven unsent: released.
    let unsent = run
        .funding
        .hold(run.run_id, 5, 50_000, LIMITS)
        .await
        .unwrap();
    run.funding
        .finish(unsent, BatchOutcome::Unsent)
        .await
        .unwrap();
    // Held and armed, then the process died: may have gone out, worst case.
    run.funding
        .hold(run.run_id, 5, 20_000, LIMITS)
        .await
        .unwrap();
    assert_eq!(
        run.funding.spent(run.run_id).await.unwrap(),
        12_000 + 30_000 + 20_000
    );
    assert_eq!(
        run.funding
            .unsettled_runs(Utc::now() + chrono::Duration::seconds(1), 10)
            .await
            .unwrap(),
        vec![run.run_id]
    );
    let charged = run.funding.settle(run.run_id).await.unwrap();
    // $0.062 at cost, rounded up once: 7 credits.
    assert_eq!(charged, 7);
    let ledger = run.ledger.lock().unwrap();
    assert_eq!(ledger.held(), 0);
    assert_eq!(ledger.released, 1);
    assert_eq!(ledger.balance, 1_000 - 7);
    // A finish after settlement changes nothing.
    drop(ledger);
    run.funding
        .finish(finished, BatchOutcome::Reported(1))
        .await
        .unwrap();
    assert!(
        run.funding
            .unsettled_runs(Utc::now() + chrono::Duration::seconds(1), 10)
            .await
            .unwrap()
            .is_empty()
    );
}

/// No credit for a batch's hold holds nothing and says so.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_batch_without_credit_is_refused(pool: PgPool) {
    let run = start(&pool, 3, Uuid::now_v7()).await;
    assert!(matches!(
        run.funding.hold(run.run_id, 1, 50_000, LIMITS).await,
        Err(ResearchFundingError::OutOfCredit)
    ));
    assert_eq!(run.funding.spent(run.run_id).await.unwrap(), 0);
    assert_eq!(run.funding.settle(run.run_id).await.unwrap(), 0);
}

/// What runs charged is read back from their settlement, by run and by
/// team since a time; an unsettled run counts nothing until it settles.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn charges_read_back_by_run_and_by_team_day(pool: PgPool) {
    let team = Uuid::now_v7();
    let run = start(&pool, 1_000, team).await;
    let batch = run
        .funding
        .hold(run.run_id, 1, 50_000, LIMITS)
        .await
        .unwrap();
    run.funding
        .finish(batch, BatchOutcome::Reported(42_000))
        .await
        .unwrap();
    let since = Utc::now() - chrono::Duration::hours(1);
    assert!(
        run.funding.charged(&[run.run_id]).await.unwrap().is_empty(),
        "not settled yet"
    );
    assert_eq!(run.funding.charged_since(team, since).await.unwrap(), 0);
    assert_eq!(run.funding.settle(run.run_id).await.unwrap(), 5);
    assert_eq!(
        run.funding
            .charged(&[run.run_id, Uuid::now_v7()])
            .await
            .unwrap(),
        HashMap::from([(run.run_id, 5)])
    );
    assert_eq!(run.funding.charged_since(team, since).await.unwrap(), 5);
    assert_eq!(
        run.funding
            .charged_since(Uuid::now_v7(), since)
            .await
            .unwrap(),
        0
    );
}
