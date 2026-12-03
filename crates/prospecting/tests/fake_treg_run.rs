//! A research run end to end, as the harness composes it, against a fake
//! treg and a fake platform: the real list store (workspace databases in
//! MacroDB), the real research funding, and treg's and the platform's wire
//! protocols. Nothing here reaches the network.

// The real databases service nests deeply in the test's futures.
#![recursion_limit = "256"]

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use ai_billing::domain::research::ResearchFunding;
use ai_billing::outbound::pg_research_funding::PgResearchFunding;
use authentication_service_client::AuthServiceClient;
use databases::domain::ports::DatabasesService;
use entity_access::domain::models::{EntityAccessReceipt, EntityType, ViewAccessLevel};
use entity_access::domain::service::EntityAccessServiceImpl;
use entity_access::outbound::PgAccessRepository;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_event_broker::domain::service::NoopMacroEventBroker;
use macro_user_id::user_id::MacroUserIdStr;
use macro_uuid::Uuid;
use models_databases::{DatabaseId, TableId};
use prospecting::domain::models::{
    CompanyQuery, Field, ProspectingError, Recipe, RunAction, RunStatus, Stopped,
};
use prospecting::domain::service::Prospecting;
use prospecting::outbound::pg_list_store::PgListStore;
use prospecting::outbound::treg_gateway::TregGateway;
use serde_json::{Value, json};
use sqlx::PgPool;
use treg_client::TregClient;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const ORGANIZATION: Uuid = Uuid::from_u128(0x0a9a_0000_0000_7000_8000_0000_0000_0051);

/// The platform's prepaid credits for one organization, by the rules the
/// research funding relies on: a hold is the batch's worst case in whole
/// cents, refused (402) past the balance; settlement charges a message's
/// cost rounded up once. `refuse` answers every hold with that status.
#[derive(Default)]
struct Ledger {
    balance: u64,
    holds: BTreeMap<String, u64>,
    reserves: u32,
    settled: Vec<u64>,
    refuse: Option<u16>,
    /// Answers every settlement with this status.
    refuse_settle: Option<u16>,
}

struct Platform(Arc<Mutex<Ledger>>);

fn cents(micros: u64) -> u64 {
    micros.div_ceil(10_000).max(1)
}

impl Respond for Platform {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let micros = |value: &Value| value.as_str().unwrap().parse::<u64>().unwrap();
        let mut ledger = self.0.lock().unwrap();
        match request.url.path() {
            "/internal/amalgament/credits/reserve" => {
                assert_eq!(
                    body["model"], "research/treg",
                    "research is held under its own model"
                );
                ledger.reserves += 1;
                if let Some(status) = ledger.refuse {
                    return ResponseTemplate::new(status);
                }
                let amount = cents(micros(&body["maxProviderCostMicros"]));
                if ledger.holds.values().sum::<u64>() + amount > ledger.balance {
                    return ResponseTemplate::new(402);
                }
                let id = Uuid::now_v7().to_string();
                ledger.holds.insert(id.clone(), amount);
                ResponseTemplate::new(200).set_body_json(json!({
                    "organizationId": ORGANIZATION, "reservationId": id,
                    "amountMinor": amount, "replayed": false,
                }))
            }
            "/internal/amalgament/credits/arm" => {
                ResponseTemplate::new(200).set_body_json(json!({"armed": true}))
            }
            "/internal/amalgament/credits/trim" => {
                let id = body["reservationId"].as_str().unwrap().to_owned();
                let amount = *ledger.holds.get(&id).unwrap();
                ResponseTemplate::new(200)
                    .set_body_json(json!({"amountMinor": amount.to_string(), "trimmed": false}))
            }
            "/internal/amalgament/credits/release" => {
                ledger.holds.remove(body["reservationId"].as_str().unwrap());
                ResponseTemplate::new(200).set_body_json(json!({"released": true}))
            }
            "/internal/amalgament/credits/settle" => {
                if let Some(status) = ledger.refuse_settle {
                    return ResponseTemplate::new(status);
                }
                for id in body["reservationIds"].as_array().unwrap() {
                    ledger.holds.remove(id.as_str().unwrap());
                }
                let price = micros(&body["message"]["providerCostMicros"]).div_ceil(10_000);
                ledger.balance -= price;
                ledger.settled.push(price);
                ResponseTemplate::new(200)
                    .set_body_json(json!({"chargedMinor": price.to_string(), "replayed": false}))
            }
            other => panic!("the platform has no {other}"),
        }
    }
}

/// treg: answers each call with the next scripted answer, or the last one
/// again, reporting `cost` in its cost header.
struct Treg(Arc<Mutex<VecDeque<(Value, u64)>>>);

impl Respond for Treg {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        assert_eq!(request.headers.get("X-Treg-Token").unwrap(), "test-key");
        let mut script = self.0.lock().unwrap();
        let (body, cost) = if script.len() > 1 {
            script.pop_front().unwrap()
        } else {
            script.front().cloned().unwrap()
        };
        ResponseTemplate::new(200)
            .insert_header("X-Treg-Cost-Micro", cost.to_string())
            .set_body_json(body)
    }
}

/// Table changes no one listens to.
struct Unheard;

impl databases::domain::ports::TableEventPublisher for Unheard {
    type Error = std::convert::Infallible;
    async fn database_changed(&self, _: DatabaseId) -> Result<(), Self::Error> {
        Ok(())
    }
    async fn table_changed(
        &self,
        _: DatabaseId,
        _: TableId,
        _: databases::domain::models::TableVersion,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
    async fn awareness(
        &self,
        _: DatabaseId,
        _: &MacroUserIdStr<'_>,
        _: bool,
        _: &databases::domain::models::Awareness,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
}

type Databases = databases::wiring::PgDatabasesService<
    Unheard,
    NoopMacroEventBroker,
    EntityAccessServiceImpl<PgAccessRepository>,
>;
type Service = Prospecting<TregGateway, PgListStore<Databases, Databases>, PgResearchFunding>;

struct World {
    service: Service,
    databases: Arc<Databases>,
    ledger: Arc<Mutex<Ledger>>,
    treg: MockServer,
    user: MacroUserIdStr<'static>,
    platform: MockServer,
}

/// A person on a team, a platform holding `balance` credits for them, and
/// treg answering from `script`; `key` is the treg key, if set.
async fn world(pool: &PgPool, balance: u64, script: Vec<(Value, u64)>, key: Option<&str>) -> World {
    let user = MacroUserIdStr::try_from(format!(
        "macro|prospector-{}@example.invalid",
        Uuid::now_v7()
    ))
    .unwrap();
    let macro_user_id = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $2, $2)",
        macro_user_id,
        user.as_ref(),
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        r#"INSERT INTO "User" (id, email, macro_user_id) VALUES ($1, $1, $2)"#,
        user.as_ref(),
        macro_user_id
    )
    .execute(pool)
    .await
    .unwrap();
    let team_id = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO team (id, name, owner_id) VALUES ($1, 'Team', $2)",
        team_id,
        user.as_ref()
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO team_user (user_id, team_id, team_role) VALUES ($1, $2, 'owner'::team_role)",
        user.as_ref(),
        team_id,
    )
    .execute(pool)
    .await
    .unwrap();

    let platform = MockServer::start().await;
    let ledger = Arc::new(Mutex::new(Ledger {
        balance,
        ..Ledger::default()
    }));
    Mock::given(method("POST"))
        .respond_with(Platform(ledger.clone()))
        .mount(&platform)
        .await;
    let treg = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(Treg(Arc::new(Mutex::new(script.into()))))
        .mount(&treg)
        .await;

    let entity_access = Arc::new(EntityAccessServiceImpl::new(PgAccessRepository::new(
        pool.clone(),
    )));
    let databases = Arc::new(databases::wiring::build_service(
        pool.clone(),
        entity_access,
        Unheard,
        NoopMacroEventBroker,
    ));
    let service = Prospecting::new(
        TregGateway::new(TregClient::with_base_url(
            key.map(str::to_owned),
            &treg.uri(),
        )),
        PgListStore::new(pool.clone(), databases.clone(), databases.clone()),
        PgResearchFunding::new(
            pool.clone(),
            Arc::new(AuthServiceClient::new(
                "test-key".to_owned(),
                platform.uri(),
            )),
        ),
    );
    World {
        service,
        databases,
        ledger,
        treg,
        user,
        platform,
    }
}

fn companies(rows: u16) -> Recipe {
    Recipe::Companies {
        query: CompanyQuery {
            industries: vec!["Dentists".into()],
            ..CompanyQuery::default()
        },
        rows,
    }
}

/// A page of `count` companies, with a next page when `more`.
fn page(prefix: &str, count: usize, more: bool) -> Value {
    json!({
        "leads": (0..count).map(|i| json!({"name": format!("{prefix} {i}"), "website": format!("https://{prefix}{i}.com")})).collect::<Vec<_>>(),
        "pagination": {"token": if more { Some("next") } else { None }},
    })
}

async fn treg_calls(treg: &MockServer) -> usize {
    treg.received_requests().await.unwrap().len()
}

/// A run holds each call on the platform, calls treg, writes the rows into
/// a workspace database the AI reads like any other, settles once at what
/// treg reported, and lands in the history with its charge.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_run_holds_calls_treg_writes_rows_and_settles_at_cost(pool: PgPool) {
    let world = world(
        &pool,
        1_000,
        vec![(page("Acme", 3, false), 1_140)],
        Some("test-key"),
    )
    .await;
    let caller = world.service.caller(world.user.clone()).await.unwrap();
    assert!(world.service.available());

    let report = world
        .service
        .find(&caller, "Denver dentists", companies(3), None)
        .await
        .unwrap();
    assert_eq!((report.added, report.calls, report.stopped), (3, 1, None));
    assert_eq!(treg_calls(&world.treg).await, 1);
    {
        let ledger = world.ledger.lock().unwrap();
        assert_eq!(ledger.reserves, 1, "one hold for the one call");
        assert!(
            ledger.holds.is_empty(),
            "nothing left held after settlement"
        );
        // $0.00114 at cost, rounded up once: one credit.
        assert_eq!(ledger.settled, vec![1]);
        assert_eq!(ledger.balance, 999);
    }

    // The rows, read back through the list store.
    let (list, rows) = world
        .service
        .rows(&caller, report.list.id, None, 50)
        .await
        .unwrap();
    assert_eq!(list.rows, 3);
    // The store pages by row id, not by insertion order.
    let mut names: Vec<_> = rows
        .rows
        .iter()
        .map(|row| row.prospect.get(Field::Name).unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["Acme 0", "Acme 1", "Acme 2"]);

    // The list is an ordinary database with the list's columns, which the
    // database tools read and search like any other.
    let receipt = EntityAccessReceipt::<ViewAccessLevel>::dangerously_assert_internal_user(
        &list.database_id.to_string(),
        EntityType::Database,
    );
    let detail = world.databases.get_database(receipt).await.unwrap();
    let columns: Vec<_> = detail.tables[0]
        .columns
        .iter()
        .map(|column| column.name().to_owned())
        .collect();
    for column in ["Name", "Website", "Industry", "Source"] {
        assert!(
            columns.iter().any(|name| name == column),
            "{column} in {columns:?}"
        );
    }

    // The history shows the run and its charge.
    let runs = world.service.runs(&caller, Some(list.id)).await.unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(
        (
            runs[0].run_id,
            runs[0].action,
            runs[0].added,
            runs[0].charged_minor
        ),
        (report.run_id, RunAction::Find, 3, Some(1))
    );
    assert_eq!(
        world
            .service
            .limits(&caller)
            .await
            .unwrap()
            .charged_today_minor,
        1
    );
}

/// A run stops at the $2 run limit, keeping what it found; once the
/// workspace's runs reach $10 in a day the next run makes no call.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_run_limit_stops_a_run_and_the_day_limit_stops_the_next(pool: PgPool) {
    // Each first page reports $1.999, so the second page's $0.038 hold
    // passes the run limit.
    let world = world(
        &pool,
        5_000,
        vec![(page("Co", 100, true), 1_999_000)],
        Some("test-key"),
    )
    .await;
    let caller = world.service.caller(world.user.clone()).await.unwrap();
    for run in 0..5 {
        let report = world
            .service
            .find(&caller, &format!("Run {run}"), companies(500), None)
            .await
            .unwrap();
        assert_eq!(
            (report.added, report.calls, report.stopped),
            (100, 1, Some(Stopped::RunLimit)),
            "run {run}"
        );
    }
    assert_eq!(treg_calls(&world.treg).await, 5);
    // $9.995 spent today: the next call's hold would pass $10.
    let report = world
        .service
        .find(&caller, "Run 5", companies(500), None)
        .await
        .unwrap();
    assert_eq!(
        (report.added, report.calls, report.stopped),
        (0, 0, Some(Stopped::DayLimit))
    );
    assert_eq!(
        treg_calls(&world.treg).await,
        5,
        "nothing goes out past the day limit"
    );
    let ledger = world.ledger.lock().unwrap();
    assert!(ledger.holds.is_empty());
    assert_eq!(ledger.settled, vec![200, 200, 200, 200, 200]);
    drop(ledger);
    let limits = world.service.limits(&caller).await.unwrap();
    assert_eq!(
        (
            limits.run_micros,
            limits.day_micros,
            limits.charged_today_minor
        ),
        (2_000_000, 10_000_000, 1_000)
    );
    assert!(Stopped::DayLimit.message().contains("daily research limit"));
}

/// Without a treg key nothing runs and the person is told research is not
/// available; a platform that refuses the hold stops the run in plain words
/// and calls nothing.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_missing_key_or_a_refusing_platform_says_so_and_calls_nothing(pool: PgPool) {
    let script = || vec![(page("Acme", 3, false), 1_140)];
    let unkeyed = world(&pool, 1_000, script(), None).await;
    assert!(!unkeyed.service.available());
    let caller = unkeyed.service.caller(unkeyed.user.clone()).await.unwrap();
    let error = unkeyed
        .service
        .find(&caller, "L", companies(3), None)
        .await
        .unwrap_err();
    assert!(matches!(error, ProspectingError::NotConfigured));
    assert_eq!(error.to_string(), "research is not available yet");
    assert_eq!(treg_calls(&unkeyed.treg).await, 0);
    assert_eq!(unkeyed.ledger.lock().unwrap().reserves, 0);

    // No credit: the run stops, saying to add credits.
    let broke = world(&pool, 0, script(), Some("test-key")).await;
    let caller = broke.service.caller(broke.user.clone()).await.unwrap();
    let report = broke
        .service
        .find(&caller, "L", companies(3), None)
        .await
        .unwrap();
    assert_eq!(
        (report.calls, report.stopped),
        (0, Some(Stopped::OutOfCredit))
    );
    assert!(Stopped::OutOfCredit.message().contains("Add credits"));
    assert_eq!(treg_calls(&broke.treg).await, 0);

    // Not a paying member: refused outright.
    let outsider = world(&pool, 1_000, script(), Some("test-key")).await;
    outsider.ledger.lock().unwrap().refuse = Some(403);
    let caller = outsider
        .service
        .caller(outsider.user.clone())
        .await
        .unwrap();
    let error = outsider
        .service
        .find(&caller, "L", companies(3), None)
        .await
        .unwrap_err();
    assert!(matches!(error, ProspectingError::NotBillable));
    assert_eq!(
        error.to_string(),
        "research is not available for this account"
    );
    assert_eq!(treg_calls(&outsider.treg).await, 0);

    // A platform that cannot answer fails closed.
    let down = world(&pool, 1_000, script(), Some("test-key")).await;
    down.ledger.lock().unwrap().refuse = Some(503);
    let caller = down.service.caller(down.user.clone()).await.unwrap();
    assert!(matches!(
        down.service.find(&caller, "L", companies(3), None).await,
        Err(ProspectingError::Internal(_))
    ));
    assert_eq!(treg_calls(&down.treg).await, 0);
}

/// A run whose settlement the platform refuses keeps its rows and shows no
/// charge; once recovery settles it on the ledger, the history and today's
/// total show the charge.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_settlement_left_for_recovery_shows_once_recovered(pool: PgPool) {
    let world = world(
        &pool,
        1_000,
        vec![(page("Acme", 3, false), 1_140)],
        Some("test-key"),
    )
    .await;
    world.ledger.lock().unwrap().refuse_settle = Some(503);
    let caller = world.service.caller(world.user.clone()).await.unwrap();
    let report = world
        .service
        .find(&caller, "Denver dentists", companies(3), None)
        .await
        .unwrap();
    assert_eq!(report.added, 3);
    let runs = world.service.runs(&caller, None).await.unwrap();
    assert_eq!(
        (runs[0].status, runs[0].charged_minor),
        (RunStatus::Done, None)
    );
    assert_eq!(
        world
            .service
            .limits(&caller)
            .await
            .unwrap()
            .charged_today_minor,
        0
    );

    // Recovery settles the run through the same funding.
    world.ledger.lock().unwrap().refuse_settle = None;
    let recovery = PgResearchFunding::new(
        pool.clone(),
        Arc::new(AuthServiceClient::new(
            "test-key".to_owned(),
            world.platform.uri(),
        )),
    );
    assert_eq!(recovery.settle(report.run_id).await.unwrap(), 1);
    let runs = world.service.runs(&caller, None).await.unwrap();
    assert_eq!(runs[0].charged_minor, Some(1));
    assert_eq!(
        world
            .service
            .limits(&caller)
            .await
            .unwrap()
            .charged_today_minor,
        1
    );
    assert_eq!(treg_calls(&world.treg).await, 1);
}
