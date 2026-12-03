use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use ai_billing::domain::research::ResearchLimits;
use chrono::DateTime;
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::{Value, json};

use super::*;
use crate::domain::models::{CompanyQuery, PeopleQuery, StoredProspect};
use crate::domain::ports::Outlets;

/// Answers each endpoint from a queue of scripted outcomes.
#[derive(Default)]
struct Gateway {
    configured: bool,
    answers: Mutex<BTreeMap<&'static str, VecDeque<CallOutcome>>>,
    calls: Mutex<Vec<DataCall>>,
}

impl Gateway {
    fn on() -> Self {
        Self {
            configured: true,
            ..Self::default()
        }
    }
    fn script(&self, endpoint: &'static str, outcome: CallOutcome) {
        self.answers
            .lock()
            .unwrap()
            .entry(endpoint)
            .or_default()
            .push_back(outcome);
    }
}

impl DataGateway for Gateway {
    fn configured(&self) -> bool {
        self.configured
    }
    async fn call(&self, call: &DataCall) -> CallOutcome {
        self.calls.lock().unwrap().push(call.clone());
        self.answers
            .lock()
            .unwrap()
            .get_mut(call.endpoint)
            .and_then(VecDeque::pop_front)
            .unwrap_or(CallOutcome::Answered {
                body: json!({}),
                cost_micros: 0,
            })
    }
}

#[derive(Default)]
struct Store {
    lists: Mutex<Vec<(ProspectList, Vec<StoredProspect>)>>,
    /// Each run with the person who started it.
    runs: Mutex<Vec<(String, RunRecord)>>,
    /// Whether saving rows fails.
    append_fails: AtomicBool,
}

#[derive(Debug, thiserror::Error)]
#[error("store failed")]
struct StoreError;

impl Store {
    fn rows(&self) -> Vec<Prospect> {
        self.lists.lock().unwrap()[0]
            .1
            .iter()
            .map(|row| row.prospect.clone())
            .collect()
    }
}

impl ListStore for Store {
    type Err = StoreError;
    async fn team_of(&self, _: &str) -> Result<Option<Uuid>, StoreError> {
        Ok(Some(Uuid::from_u128(7)))
    }
    async fn create(
        &self,
        caller: &Caller,
        name: &str,
        recipe: &Recipe,
    ) -> Result<ProspectList, StoreError> {
        let list = ProspectList {
            id: ListId(Uuid::now_v7()),
            team_id: caller.team_id,
            name: name.to_owned(),
            kind: recipe.kind(),
            database_id: Uuid::now_v7(),
            rows: 0,
            recipe: recipe.clone(),
            created_at: DateTime::UNIX_EPOCH,
            refreshed_at: DateTime::UNIX_EPOCH,
        };
        self.lists.lock().unwrap().push((list.clone(), Vec::new()));
        Ok(list)
    }
    async fn get(&self, team_id: Uuid, list: ListId) -> Result<Option<ProspectList>, StoreError> {
        Ok(self
            .lists
            .lock()
            .unwrap()
            .iter()
            .map(|(l, _)| l.clone())
            .find(|l| l.id == list && l.team_id == team_id))
    }
    async fn lists(&self, team_id: Uuid) -> Result<Vec<ProspectList>, StoreError> {
        Ok(self
            .lists
            .lock()
            .unwrap()
            .iter()
            .map(|(l, _)| l.clone())
            .filter(|l| l.team_id == team_id)
            .collect())
    }
    async fn keys(&self, list: &ProspectList) -> Result<HashSet<String>, StoreError> {
        let lists = self.lists.lock().unwrap();
        let (_, rows) = lists.iter().find(|(l, _)| l.id == list.id).unwrap();
        Ok(rows
            .iter()
            .filter_map(|row| row.prospect.key(list.kind))
            .collect())
    }
    async fn append(
        &self,
        _: &Caller,
        list: &ProspectList,
        rows: &[Prospect],
    ) -> Result<u32, StoreError> {
        if self.append_fails.load(Ordering::SeqCst) {
            return Err(StoreError);
        }
        let mut lists = self.lists.lock().unwrap();
        let entry = lists.iter_mut().find(|(l, _)| l.id == list.id).unwrap();
        entry
            .1
            .extend(rows.iter().cloned().map(|prospect| StoredProspect {
                row_id: Uuid::now_v7(),
                prospect,
            }));
        Ok(u32::try_from(entry.1.len()).unwrap())
    }
    async fn page(
        &self,
        list: &ProspectList,
        after: Option<Uuid>,
        limit: u16,
    ) -> Result<ProspectPage, StoreError> {
        let lists = self.lists.lock().unwrap();
        let (_, rows) = lists.iter().find(|(l, _)| l.id == list.id).unwrap();
        let start = after.map_or(0, |after| {
            rows.iter().position(|r| r.row_id == after).unwrap() + 1
        });
        let page: Vec<_> = rows[start..]
            .iter()
            .take(usize::from(limit))
            .cloned()
            .collect();
        let next = (start + page.len() < rows.len()).then(|| page.last().unwrap().row_id);
        Ok(ProspectPage { rows: page, next })
    }
    async fn set_fields(
        &self,
        _: &Caller,
        list: &ProspectList,
        cells: &[(Uuid, Field, String)],
    ) -> Result<(), StoreError> {
        let mut lists = self.lists.lock().unwrap();
        let entry = lists.iter_mut().find(|(l, _)| l.id == list.id).unwrap();
        for (row_id, field, value) in cells {
            let row = entry
                .1
                .iter_mut()
                .find(|row| row.row_id == *row_id)
                .unwrap();
            row.prospect.set(*field, value.clone());
        }
        Ok(())
    }
    async fn touch(
        &self,
        list: &ProspectList,
        rows: u32,
        _: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let mut lists = self.lists.lock().unwrap();
        lists
            .iter_mut()
            .find(|(l, _)| l.id == list.id)
            .unwrap()
            .0
            .rows = rows;
        Ok(())
    }
    async fn start_run(&self, user: &str, run: &RunRecord) -> Result<bool, StoreError> {
        let mut runs = self.runs.lock().unwrap();
        match runs
            .iter_mut()
            .find(|(_, known)| known.run_id == run.run_id)
        {
            Some((owner, failed))
                if failed.status == RunStatus::Failed
                    && owner == user
                    && failed.team_id == run.team_id =>
            {
                *failed = run.clone();
            }
            Some(_) => return Ok(false),
            None => runs.push((user.to_owned(), run.clone())),
        }
        Ok(true)
    }
    async fn update_run(&self, run: &RunRecord) -> Result<(), StoreError> {
        let mut runs = self.runs.lock().unwrap();
        let (_, known) = runs
            .iter_mut()
            .find(|(_, known)| known.run_id == run.run_id)
            .unwrap();
        *known = run.clone();
        Ok(())
    }
    async fn run(
        &self,
        team_id: Uuid,
        user: &str,
        run_id: Uuid,
    ) -> Result<Option<RunRecord>, StoreError> {
        let runs = self.runs.lock().unwrap();
        Ok(runs
            .iter()
            .find(|(owner, run)| run.run_id == run_id && run.team_id == team_id && owner == user)
            .map(|(_, run)| run.clone()))
    }
    async fn runs(
        &self,
        team_id: Uuid,
        list: Option<ListId>,
        limit: u16,
    ) -> Result<Vec<RunRecord>, StoreError> {
        let runs = self.runs.lock().unwrap();
        Ok(runs
            .iter()
            .rev()
            .map(|(_, run)| run)
            .filter(|run| run.team_id == team_id && list.is_none_or(|list| run.list_id == list))
            .take(usize::from(limit))
            .cloned()
            .collect())
    }
}

/// Holds up to `allow` batches, then answers `refusal`.
struct Funding {
    allow: usize,
    refusal: fn() -> ResearchFundingError,
    holds: Mutex<Vec<(u32, u64)>>,
    finished: Mutex<Vec<BatchOutcome>>,
    settled: Mutex<u32>,
    /// What each settled run charged, as the ledger has it.
    charged: Mutex<HashMap<Uuid, u64>>,
    /// Whether settlement fails (and is left for recovery).
    settle_fails: AtomicBool,
}

impl Funding {
    fn open() -> Self {
        Self::until(usize::MAX, || ResearchFundingError::RunLimit)
    }
    fn until(allow: usize, refusal: fn() -> ResearchFundingError) -> Self {
        Self {
            allow,
            refusal,
            holds: Mutex::default(),
            finished: Mutex::default(),
            settled: Mutex::default(),
            charged: Mutex::default(),
            settle_fails: AtomicBool::new(false),
        }
    }
}

impl ResearchFunding for Funding {
    async fn open_run(&self, _: NewResearchRun<'_>) -> Result<(), ResearchFundingError> {
        Ok(())
    }
    async fn hold(
        &self,
        _: Uuid,
        calls: u32,
        max: u64,
        limits: ResearchLimits,
    ) -> Result<ResearchBatch, ResearchFundingError> {
        assert_eq!(
            limits, LIMITS,
            "every hold is checked against the phase-1 limits"
        );
        let mut holds = self.holds.lock().unwrap();
        if holds.len() >= self.allow {
            return Err((self.refusal)());
        }
        holds.push((calls, max));
        Ok(ResearchBatch {
            batch_id: Uuid::now_v7(),
        })
    }
    async fn finish(
        &self,
        _: ResearchBatch,
        outcome: BatchOutcome,
    ) -> Result<(), ResearchFundingError> {
        self.finished.lock().unwrap().push(outcome);
        Ok(())
    }
    /// Every run charges 7 credits.
    async fn settle(&self, run_id: Uuid) -> Result<u64, ResearchFundingError> {
        *self.settled.lock().unwrap() += 1;
        if self.settle_fails.load(Ordering::SeqCst) {
            return Err(ResearchFundingError::Internal(rootcause::report!(
                "platform down"
            )));
        }
        self.charged.lock().unwrap().insert(run_id, 7);
        Ok(7)
    }
    async fn spent(&self, _: Uuid) -> Result<u64, ResearchFundingError> {
        Ok(0)
    }
    async fn charged(&self, run_ids: &[Uuid]) -> Result<HashMap<Uuid, u64>, ResearchFundingError> {
        let charged = self.charged.lock().unwrap();
        Ok(run_ids
            .iter()
            .filter_map(|id| charged.get(id).map(|credits| (*id, *credits)))
            .collect())
    }
    async fn charged_since(&self, _: Uuid, _: DateTime<Utc>) -> Result<u64, ResearchFundingError> {
        Ok(self.charged.lock().unwrap().values().sum())
    }
}

fn caller() -> Caller {
    Caller {
        user: MacroUserIdStr::try_from("macro|prospector@example.invalid".to_owned()).unwrap(),
        team_id: Uuid::from_u128(7),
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

fn leads(names: &[&str], token: Option<&str>) -> Value {
    json!({
        "leads": names.iter().map(|name| json!({"name": name, "website": format!("https://{}.com", name.to_lowercase())})).collect::<Vec<_>>(),
        "pagination": {"token": token},
    })
}

fn answered(body: Value, cost: u64) -> CallOutcome {
    CallOutcome::Answered {
        body,
        cost_micros: cost,
    }
}

#[tokio::test]
async fn a_list_fills_page_by_page_each_call_held_and_the_run_settled_once() {
    let gateway = Gateway::on();
    let names: Vec<String> = (0..100).map(|i| format!("Co{i}")).collect();
    let first: Vec<&str> = names.iter().map(String::as_str).collect();
    gateway.script(
        "icypeas.companies.search",
        answered(leads(&first, Some("t2")), 38_000),
    );
    gateway.script(
        "icypeas.companies.search",
        answered(leads(&["Last", "Final"], None), 760),
    );
    let service = Prospecting::new(gateway, Store::default(), Funding::open());
    let report = service
        .find(&caller(), "Denver dentists", companies(150), None)
        .await
        .unwrap();
    assert_eq!(report.added, 102);
    assert_eq!(report.calls, 2);
    assert_eq!(report.list.rows, 102);
    assert_eq!(report.stopped, Some(Stopped::Exhausted));
    assert_eq!(
        *service.funding.holds.lock().unwrap(),
        vec![(1, 38_000), (1, 19_000)]
    );
    assert_eq!(
        *service.funding.finished.lock().unwrap(),
        vec![BatchOutcome::Reported(38_000), BatchOutcome::Reported(760)]
    );
    assert_eq!(*service.funding.settled.lock().unwrap(), 1);
    // The second page continued after the first.
    assert_eq!(
        service.gateway.calls.lock().unwrap()[1].body["pagination"]["token"],
        "t2"
    );
}

#[tokio::test]
async fn a_refresh_adds_only_rows_the_list_does_not_have() {
    let gateway = Gateway::on();
    gateway.script(
        "icypeas.companies.search",
        answered(leads(&["Acme", "Beta"], None), 760),
    );
    gateway.script(
        "icypeas.companies.search",
        answered(leads(&["Beta", "Gamma", "Acme"], None), 1_140),
    );
    let service = Prospecting::new(gateway, Store::default(), Funding::open());
    let first = service
        .find(&caller(), "List", companies(10), None)
        .await
        .unwrap();
    let again = service
        .refresh(&caller(), first.list.id, None)
        .await
        .unwrap();
    assert_eq!((again.added, again.duplicates), (1, 2));
    assert_eq!(again.list.rows, 3);
    let names: Vec<_> = service
        .store
        .rows()
        .iter()
        .map(|r| r.get(Field::Name).unwrap().to_owned())
        .collect();
    assert_eq!(names, ["Acme", "Beta", "Gamma"]);
    // Another workspace cannot see or refresh it.
    let stranger = Caller {
        team_id: Uuid::from_u128(8),
        ..caller()
    };
    assert!(matches!(
        service.refresh(&stranger, first.list.id, None).await,
        Err(ProspectingError::NotFound)
    ));
}

#[tokio::test]
async fn a_run_stops_at_its_limit_keeping_what_it_found() {
    let gateway = Gateway::on();
    let names: Vec<String> = (0..100).map(|i| format!("N{i}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    gateway.script(
        "icypeas.companies.search",
        answered(leads(&names, Some("t")), 38_000),
    );
    let service = Prospecting::new(
        gateway,
        Store::default(),
        Funding::until(1, || ResearchFundingError::RunLimit),
    );
    let report = service
        .find(&caller(), "Big", companies(500), None)
        .await
        .unwrap();
    assert_eq!(report.stopped, Some(Stopped::RunLimit));
    assert_eq!(report.added, 100);
    assert_eq!(report.calls, 1);
    assert_eq!(*service.funding.settled.lock().unwrap(), 1);
}

#[tokio::test]
async fn limits_and_credit_refusals_stop_the_run_in_plain_words() {
    for (refusal, stopped) in [
        (
            (|| ResearchFundingError::DayLimit) as fn() -> ResearchFundingError,
            Stopped::DayLimit,
        ),
        (|| ResearchFundingError::OutOfCredit, Stopped::OutOfCredit),
        (
            || ResearchFundingError::SpendLimitReached,
            Stopped::SpendLimit,
        ),
    ] {
        let service = Prospecting::new(Gateway::on(), Store::default(), Funding::until(0, refusal));
        let report = service
            .find(&caller(), "L", companies(10), None)
            .await
            .unwrap();
        assert_eq!(report.stopped, Some(stopped));
        assert_eq!(report.calls, 0, "nothing goes out without a hold");
        assert!(service.gateway.calls.lock().unwrap().is_empty());
        assert!(!stopped.message().contains('$'), "no amounts are shown");
    }
    let service = Prospecting::new(
        Gateway::on(),
        Store::default(),
        Funding::until(0, || ResearchFundingError::NotBillable),
    );
    assert!(matches!(
        service.find(&caller(), "L", companies(10), None).await,
        Err(ProspectingError::NotBillable)
    ));
    assert_eq!(
        *service.funding.settled.lock().unwrap(),
        1,
        "the run is settled even when refused"
    );
}

#[tokio::test]
async fn a_call_that_may_have_run_unreported_is_charged_its_worst_case() {
    let gateway = Gateway::on();
    gateway.script(
        "icypeas.companies.search",
        CallOutcome::Unavailable { sent: true },
    );
    let service = Prospecting::new(gateway, Store::default(), Funding::open());
    let report = service
        .find(&caller(), "L", companies(10), None)
        .await
        .unwrap();
    assert_eq!(report.stopped, Some(Stopped::ProviderFailed));
    assert_eq!(
        *service.funding.finished.lock().unwrap(),
        vec![BatchOutcome::Unknown]
    );

    let gateway = Gateway::on();
    gateway.script(
        "icypeas.companies.search",
        CallOutcome::Unavailable { sent: false },
    );
    let service = Prospecting::new(gateway, Store::default(), Funding::open());
    service
        .find(&caller(), "L", companies(10), None)
        .await
        .unwrap();
    assert_eq!(
        *service.funding.finished.lock().unwrap(),
        vec![BatchOutcome::Unsent]
    );

    let gateway = Gateway::on();
    gateway.script(
        "icypeas.companies.search",
        CallOutcome::Refused { cost_micros: 1_000 },
    );
    let service = Prospecting::new(gateway, Store::default(), Funding::open());
    service
        .find(&caller(), "L", companies(10), None)
        .await
        .unwrap();
    assert_eq!(
        *service.funding.finished.lock().unwrap(),
        vec![BatchOutcome::Reported(1_000)]
    );
}

#[tokio::test]
async fn emails_are_found_in_held_batches_for_people_without_one() {
    let gateway = Gateway::on();
    let people: Vec<Value> = (0..30)
        .map(|i| json!({"firstname": format!("P{i}"), "lastname": "X", "profileUrl": format!("https://linkedin.com/in/p{i}")}))
        .collect();
    gateway.script(
        "icypeas.people.search",
        answered(json!({"leads": people}), 11_400),
    );
    for i in 0..30 {
        let body = if i % 2 == 0 {
            json!({"found": true, "email": format!("p{i}@x.com")})
        } else {
            json!({"found": false})
        };
        gateway.script(
            "blitzapi.people.email.find",
            answered(body, if i % 2 == 0 { 1_000 } else { 0 }),
        );
    }
    let service = Prospecting::new(gateway, Store::default(), Funding::open());
    let recipe = Recipe::People {
        query: PeopleQuery {
            titles: vec!["Owner".into()],
            ..PeopleQuery::default()
        },
        rows: 30,
    };
    let list = service
        .find(&caller(), "Owners", recipe, None)
        .await
        .unwrap()
        .list;
    let report = service
        .enrich_emails(&caller(), list.id, 100, None)
        .await
        .unwrap();
    assert_eq!(report.calls, 30);
    assert_eq!(report.added, 15);
    // One hold per batch of 25, worst case $0.001 a lookup.
    assert_eq!(
        service.funding.holds.lock().unwrap()[1..],
        [(25, 25_000), (5, 5_000)]
    );
    assert_eq!(
        service.funding.finished.lock().unwrap()[1..],
        [
            BatchOutcome::Reported(13_000),
            BatchOutcome::Reported(2_000)
        ]
    );
    let emails = service
        .store
        .rows()
        .iter()
        .filter(|row| row.get(Field::Email).is_some())
        .count();
    assert_eq!(emails, 15);
    // A second pass looks up only those still without one.
    service
        .enrich_emails(&caller(), list.id, 100, None)
        .await
        .unwrap();
    assert_eq!(
        service.funding.holds.lock().unwrap().last(),
        Some(&(15, 15_000))
    );
}

#[tokio::test]
async fn nothing_runs_unconfigured_unbounded_or_on_the_wrong_kind_of_list() {
    let service = Prospecting::new(Gateway::default(), Store::default(), Funding::open());
    assert!(matches!(
        service.find(&caller(), "L", companies(10), None).await,
        Err(ProspectingError::NotConfigured)
    ));
    let service = Prospecting::new(Gateway::on(), Store::default(), Funding::open());
    let unbounded = Recipe::Companies {
        query: CompanyQuery::default(),
        rows: 10,
    };
    assert!(matches!(
        service.find(&caller(), "L", unbounded, None).await,
        Err(ProspectingError::Invalid(_))
    ));
    assert!(
        service.store.lists.lock().unwrap().is_empty(),
        "an invalid request makes no list"
    );
    let list = service
        .find(&caller(), "Companies", companies(10), None)
        .await
        .unwrap()
        .list;
    assert!(matches!(
        service.enrich_emails(&caller(), list.id, 10, None).await,
        Err(ProspectingError::Invalid(_))
    ));
}

#[derive(Default)]
struct Outbox {
    sent: Mutex<Vec<(String, String, Option<PipelineChoice>)>>,
    /// Addresses the workspace keeps from contact.
    held: Vec<String>,
    /// Whether the do-not-contact check fails.
    dnd_down: bool,
}

#[async_trait::async_trait]
impl Outlets for Outbox {
    async fn companies(
        &self,
        _: &Caller,
        csv: String,
        pipeline: Option<PipelineChoice>,
    ) -> Result<CrmSent, String> {
        self.sent
            .lock()
            .unwrap()
            .push(("companies".into(), csv, pipeline));
        Ok(CrmSent {
            created: 2,
            ..CrmSent::default()
        })
    }
    async fn people(&self, _: &Caller, csv: String, pipeline: Uuid) -> Result<CrmSent, String> {
        self.sent.lock().unwrap().push((
            "people".into(),
            csv,
            Some(PipelineChoice::Existing { id: pipeline }),
        ));
        Ok(CrmSent::default())
    }
    async fn do_not_contact(
        &self,
        _: &Caller,
        emails: &[String],
    ) -> Result<HashSet<String>, String> {
        if self.dnd_down {
            return Err("store unavailable".into());
        }
        Ok(emails
            .iter()
            .filter(|email| self.held.contains(email))
            .cloned()
            .collect())
    }
    async fn save_csv(&self, _: &Caller, name: &str, csv: String) -> Result<Uuid, String> {
        self.sent
            .lock()
            .unwrap()
            .push(("file".into(), format!("{name}\n{csv}"), None));
        Ok(Uuid::from_u128(99))
    }
}

#[tokio::test]
async fn a_list_goes_to_the_crm_and_to_a_file_as_csv() {
    let gateway = Gateway::on();
    gateway.script(
        "icypeas.companies.search",
        answered(leads(&["Acme", "Beta"], None), 760),
    );
    let outbox = std::sync::Arc::new(Outbox::default());
    let service =
        Prospecting::new(gateway, Store::default(), Funding::open()).with_outlets(outbox.clone());
    let list = service
        .find(&caller(), "Targets", companies(10), None)
        .await
        .unwrap()
        .list;
    let new = PipelineChoice::New {
        name: "Outreach".into(),
    };
    let sent = service
        .send_to_crm(&caller(), list.id, Some(new.clone()), Some("Lead".into()))
        .await
        .unwrap();
    assert_eq!(sent.created, 2);
    let doc = service.export_csv(&caller(), list.id).await.unwrap();
    assert_eq!(doc, Uuid::from_u128(99));
    let sent = outbox.sent.lock().unwrap();
    assert_eq!(sent[0].0, "companies");
    assert!(sent[0].1.starts_with("Name,Website,"));
    assert!(sent[0].1.contains("Acme,https://acme.com,"));
    assert!(sent[0].1.lines().next().unwrap().ends_with(",Stage"));
    assert_eq!(sent[0].2, Some(new));
    assert!(sent[1].1.starts_with("Targets.csv\nName,Website,"));
    // A stage needs a pipeline; another workspace sends nothing.
    drop(sent);
    assert!(matches!(
        service
            .send_to_crm(&caller(), list.id, None, Some("Lead".into()))
            .await,
        Err(ProspectingError::Invalid(_))
    ));
    let stranger = Caller {
        team_id: Uuid::from_u128(8),
        ..caller()
    };
    assert!(matches!(
        service.export_csv(&stranger, list.id).await,
        Err(ProspectingError::NotFound)
    ));
}

#[tokio::test]
async fn people_go_to_the_crm_only_through_a_people_pipeline() {
    let gateway = Gateway::on();
    gateway.script(
        "icypeas.people.search",
        answered(
            json!({"leads": [{"firstname": "Jane", "lastname": "Doe"}]}),
            380,
        ),
    );
    let outbox = std::sync::Arc::new(Outbox::default());
    let service =
        Prospecting::new(gateway, Store::default(), Funding::open()).with_outlets(outbox.clone());
    let recipe = Recipe::People {
        query: PeopleQuery {
            titles: vec!["Owner".into()],
            ..PeopleQuery::default()
        },
        rows: 5,
    };
    let list = service
        .find(&caller(), "People", recipe, None)
        .await
        .unwrap()
        .list;
    assert!(matches!(
        service.send_to_crm(&caller(), list.id, None, None).await,
        Err(ProspectingError::Invalid(_))
    ));
    let pipeline = Uuid::from_u128(5);
    service
        .send_to_crm(
            &caller(),
            list.id,
            Some(PipelineChoice::Existing { id: pipeline }),
            None,
        )
        .await
        .unwrap();
    assert_eq!(outbox.sent.lock().unwrap()[0].0, "people");
    // Without outlets the host has no CRM to send to.
    let bare = Prospecting::new(Gateway::on(), Store::default(), Funding::open());
    assert!(matches!(
        bare.export_csv(&caller(), list.id).await,
        Err(ProspectingError::NotConfigured)
    ));
}

/// A people list whose first two people have work emails.
async fn people_with_emails(
    outbox: std::sync::Arc<Outbox>,
) -> (Prospecting<Gateway, Store, Funding>, ListId) {
    let gateway = Gateway::on();
    let leads = json!({"leads": [
        {"firstname": "Ann", "lastname": "A", "profileUrl": "https://linkedin.com/in/ann"},
        {"firstname": "Bob", "lastname": "B", "profileUrl": "https://linkedin.com/in/bob"},
        {"firstname": "Cy", "lastname": "C", "profileUrl": "https://linkedin.com/in/cy"},
    ]});
    gateway.script("icypeas.people.search", answered(leads, 1_140));
    gateway.script(
        "blitzapi.people.email.find",
        answered(json!({"found": true, "email": "ann@x.com"}), 1_000),
    );
    gateway.script(
        "blitzapi.people.email.find",
        answered(json!({"found": true, "email": "bob@x.com"}), 1_000),
    );
    gateway.script(
        "blitzapi.people.email.find",
        answered(json!({"found": false}), 0),
    );
    let service = Prospecting::new(gateway, Store::default(), Funding::open()).with_outlets(outbox);
    let recipe = Recipe::People {
        query: PeopleQuery {
            titles: vec!["Owner".into()],
            ..PeopleQuery::default()
        },
        rows: 5,
    };
    let list = service
        .find(&caller(), "People", recipe, None)
        .await
        .unwrap()
        .list;
    service
        .enrich_emails(&caller(), list.id, 10, None)
        .await
        .unwrap();
    (service, list.id)
}

#[tokio::test]
async fn people_marked_do_not_contact_never_reach_the_crm() {
    let pipeline = Some(PipelineChoice::Existing {
        id: Uuid::from_u128(5),
    });
    let outbox = std::sync::Arc::new(Outbox {
        held: vec!["bob@x.com".into()],
        ..Outbox::default()
    });
    let (service, list) = people_with_emails(outbox.clone()).await;
    let sent = service
        .send_to_crm(&caller(), list, pipeline.clone(), None)
        .await
        .unwrap();
    assert_eq!(sent.do_not_contact, 1);
    let csv = outbox.sent.lock().unwrap()[0].1.clone();
    assert!(csv.contains("ann@x.com"));
    assert!(
        !csv.contains("bob@x.com"),
        "a held address is left out: {csv}"
    );

    // A check that cannot answer sends no one.
    let outbox = std::sync::Arc::new(Outbox {
        dnd_down: true,
        ..Outbox::default()
    });
    let (service, list) = people_with_emails(outbox.clone()).await;
    assert!(matches!(
        service.send_to_crm(&caller(), list, pipeline, None).await,
        Err(ProspectingError::Invalid(_))
    ));
    assert!(outbox.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn every_run_lands_in_the_history_with_what_it_charged() {
    let gateway = Gateway::on();
    gateway.script(
        "icypeas.companies.search",
        answered(leads(&["Acme", "Beta"], None), 760),
    );
    gateway.script(
        "icypeas.companies.search",
        answered(leads(&["Beta", "Gamma"], None), 760),
    );
    let service = Prospecting::new(gateway, Store::default(), Funding::open());
    let first = service
        .find(&caller(), "Targets", companies(10), None)
        .await
        .unwrap();
    let again = service
        .refresh(&caller(), first.list.id, None)
        .await
        .unwrap();
    let runs = service.runs(&caller(), Some(first.list.id)).await.unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(
        (
            runs[0].run_id,
            runs[0].action,
            runs[0].added,
            runs[0].duplicates
        ),
        (again.run_id, RunAction::Refresh, 1, 1)
    );
    assert_eq!(
        (runs[1].run_id, runs[1].action, runs[1].added),
        (first.run_id, RunAction::Find, 2)
    );
    assert!(runs.iter().all(|run| run.charged_minor == Some(7)));
    let limits = service.limits(&caller()).await.unwrap();
    assert_eq!(
        (
            limits.run_micros,
            limits.day_micros,
            limits.charged_today_minor
        ),
        (2_000_000, 10_000_000, 14)
    );
    // Another workspace sees none of it.
    let stranger = Caller {
        team_id: Uuid::from_u128(8),
        ..caller()
    };
    assert!(service.runs(&stranger, None).await.unwrap().is_empty());
    assert!(matches!(
        service.runs(&stranger, Some(first.list.id)).await,
        Err(ProspectingError::NotFound)
    ));
}

#[test]
fn an_estimate_is_every_page_at_its_worst_case_within_the_run_limit() {
    let service = Prospecting::new(Gateway::on(), Store::default(), Funding::open());
    let estimate = service.estimate(companies(250)).unwrap();
    // Pages of 100, 100 and 50 rows at $0.00038 a row.
    assert_eq!(
        (
            estimate.rows,
            estimate.calls,
            estimate.max_micros,
            estimate.capped
        ),
        (250, 3, 95_000, false)
    );
    let estimate = service.estimate(companies(0)).unwrap();
    assert_eq!(
        (estimate.rows, estimate.calls),
        (100, 1),
        "no number means the default"
    );
    let local = Recipe::LocalBusinesses {
        query: crate::domain::models::LocalQuery {
            search: "dentists in Denver".into(),
            country: None,
        },
    };
    let estimate = service.estimate(local).unwrap();
    assert_eq!((estimate.calls, estimate.max_micros), (1, 50_000));
    let unbounded = Recipe::Companies {
        query: CompanyQuery::default(),
        rows: 10,
    };
    assert!(matches!(
        service.estimate(unbounded),
        Err(ProspectingError::Invalid(_))
    ));
}

/// A run paid for whose rows cannot be saved stays in the history as
/// settled; the same request again calls nothing and pays nothing.
#[tokio::test]
async fn a_run_whose_rows_cannot_be_saved_is_never_paid_twice() {
    let gateway = Gateway::on();
    gateway.script(
        "icypeas.companies.search",
        answered(leads(&["Acme", "Beta"], None), 760),
    );
    let service = Prospecting::new(gateway, Store::default(), Funding::open());
    service.store.append_fails.store(true, Ordering::SeqCst);
    let run_id = Uuid::now_v7();
    let failed = service
        .find(&caller(), "Targets", companies(10), Some(run_id))
        .await;
    assert!(matches!(failed, Err(ProspectingError::Internal(_))));
    let runs = service.runs(&caller(), None).await.unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(
        (
            runs[0].run_id,
            runs[0].status,
            runs[0].added,
            runs[0].calls,
            runs[0].charged_minor
        ),
        (run_id, RunStatus::Settled, 2, 1, Some(7))
    );

    // The retry is answered from the run: no hold, no call, no settlement.
    service.store.append_fails.store(false, Ordering::SeqCst);
    let retried = service
        .find(&caller(), "Targets", companies(10), Some(run_id))
        .await;
    assert!(matches!(retried, Err(ProspectingError::Invalid(message)) if message == RUN_UNSAVED));
    assert_eq!(service.gateway.calls.lock().unwrap().len(), 1);
    assert_eq!(service.funding.holds.lock().unwrap().len(), 1);
    assert_eq!(*service.funding.settled.lock().unwrap(), 1);
    assert_eq!(
        service.store.lists.lock().unwrap().len(),
        1,
        "no second list"
    );
}

/// A finished run asked for again returns its report and spends nothing.
#[tokio::test]
async fn a_repeated_request_returns_the_first_run() {
    let gateway = Gateway::on();
    gateway.script(
        "icypeas.companies.search",
        answered(leads(&["Acme", "Beta"], None), 760),
    );
    let service = Prospecting::new(gateway, Store::default(), Funding::open());
    let run_id = Uuid::now_v7();
    let first = service
        .find(&caller(), "Targets", companies(10), Some(run_id))
        .await
        .unwrap();
    let again = service
        .find(&caller(), "Targets", companies(10), Some(run_id))
        .await
        .unwrap();
    assert_eq!(
        (again.run_id, again.added, again.list.id),
        (run_id, 2, first.list.id)
    );
    let refresh = service
        .refresh(&caller(), first.list.id, Some(run_id))
        .await
        .unwrap();
    assert_eq!(refresh.run_id, run_id);
    assert_eq!(service.gateway.calls.lock().unwrap().len(), 1);
    assert_eq!(*service.funding.settled.lock().unwrap(), 1);
}

/// A run whose settlement is left for recovery shows no charge, then its
/// charge and today's total once recovery settles it.
#[tokio::test]
async fn a_recovered_settlement_shows_in_the_history_and_today() {
    let gateway = Gateway::on();
    gateway.script(
        "icypeas.companies.search",
        answered(leads(&["Acme"], None), 380),
    );
    let service = Prospecting::new(gateway, Store::default(), Funding::open());
    service.funding.settle_fails.store(true, Ordering::SeqCst);
    let report = service
        .find(&caller(), "Targets", companies(10), None)
        .await
        .unwrap();
    let runs = service.runs(&caller(), None).await.unwrap();
    assert_eq!(
        (runs[0].status, runs[0].charged_minor),
        (RunStatus::Done, None)
    );
    assert_eq!(
        service.limits(&caller()).await.unwrap().charged_today_minor,
        0
    );

    // Recovery settles the run on the ledger.
    service.funding.settle_fails.store(false, Ordering::SeqCst);
    service.funding.settle(report.run_id).await.unwrap();
    let runs = service.runs(&caller(), None).await.unwrap();
    assert_eq!(runs[0].charged_minor, Some(7));
    assert_eq!(
        service.limits(&caller()).await.unwrap().charged_today_minor,
        7
    );
}

/// A teammate repeating someone else's run id gets neither its report nor
/// the run: the id is not theirs, so it is not found and not taken over.
#[tokio::test]
async fn a_teammate_cannot_replay_or_take_over_a_run() {
    let gateway = Gateway::on();
    gateway.script(
        "icypeas.companies.search",
        answered(leads(&["Acme", "Beta"], None), 760),
    );
    let service = Prospecting::new(gateway, Store::default(), Funding::open());
    let run_id = Uuid::now_v7();
    let first = service
        .find(&caller(), "Targets", companies(10), Some(run_id))
        .await
        .unwrap();
    let teammate = Caller {
        user: MacroUserIdStr::try_from("macro|teammate@example.invalid".to_owned()).unwrap(),
        ..caller()
    };
    let replayed = service
        .refresh(&teammate, first.list.id, Some(run_id))
        .await;
    assert!(matches!(replayed, Err(ProspectingError::RunInProgress)));
    assert_eq!(
        service.gateway.calls.lock().unwrap().len(),
        1,
        "nothing ran"
    );
    assert_eq!(service.funding.holds.lock().unwrap().len(), 1);

    // A failed run is reclaimed only by the person who started it.
    let failed = Uuid::now_v7();
    let first_run = service.store.runs.lock().unwrap()[0].1.clone();
    service.store.runs.lock().unwrap().push((
        caller().user.as_ref().to_owned(),
        RunRecord {
            run_id: failed,
            status: RunStatus::Failed,
            ..first_run
        },
    ));
    let taken = service
        .refresh(&teammate, first.list.id, Some(failed))
        .await;
    assert!(matches!(taken, Err(ProspectingError::RunInProgress)));
    let owner = service
        .refresh(&caller(), first.list.id, Some(failed))
        .await
        .unwrap();
    assert_eq!(owner.run_id, failed);
}
