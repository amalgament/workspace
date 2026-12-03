//! `worker.crm.upsertContact` and `worker.pipeline.upsertEntry` on the run
//! path: the manifest decides what a run may write, the run's and the
//! worker's limits how much, and the CRM is always asked as the person the
//! run acts for, on the worker's team.

use std::collections::BTreeMap;

use ::crm::domain::feed::models::NewEntryRecord;
use ::crm::domain::feed::{
    ContactOutcome, ContactUpserted, DoNotContact, EntryOutcome, EntryUpserted, FeedError,
    FeedOrigin, PipelineFacts, UpsertContact, UpsertEntry,
};

use super::*;
use crate::domain::models::DeclaredPipeline;
use crate::domain::run::models::{RunProfile, WORKER_CRM_WRITES_PER_DAY};
use crate::domain::run::ports::WorkerCrm;

const LOANS: Uuid = Uuid::from_u128(0x0c12_0000_0000_0000_0000_0000_0000_0001);
const OTHER_PIPELINE: Uuid = Uuid::from_u128(0x0c12_0000_0000_0000_0000_0000_0000_0002);
const STAGE_COLUMN: Uuid = Uuid::from_u128(0xc01);
const LOAN_COLUMN: Uuid = Uuid::from_u128(0xc02);
const TEAM_B_PIPELINE: Uuid = Uuid::from_u128(0x0c12_0000_0000_0000_0000_0000_0000_000b);

/// A CRM that records who asked for what. Team A has two pipelines; team
/// B's is refused to anyone asking for team A.
#[derive(Default)]
struct Crm {
    holds: Mutex<Vec<FeedOrigin>>,
    contacts: Mutex<Vec<FeedOrigin>>,
    entries: Mutex<Vec<(FeedOrigin, UpsertEntry)>>,
}

#[async_trait]
impl WorkerCrm for Crm {
    async fn pipeline_facts(
        &self,
        origin: &FeedOrigin,
        pipeline: Uuid,
    ) -> Result<PipelineFacts, FeedError> {
        if origin.team != TEAM_A || ![LOANS, OTHER_PIPELINE].contains(&pipeline) {
            return Err(FeedError::Refused(
                "This pipeline is not available to the person this runs as.".to_owned(),
            ));
        }
        Ok(PipelineFacts {
            name: "Loans".to_owned(),
            fields: vec![
                (STAGE_COLUMN, "Stage".to_owned()),
                (LOAN_COLUMN, "Loan Number".to_owned()),
                (Uuid::from_u128(0xc03), "Amount".to_owned()),
            ],
        })
    }

    async fn upsert_contact(
        &self,
        origin: &FeedOrigin,
        _request: UpsertContact,
    ) -> Result<ContactUpserted, FeedError> {
        self.contacts.lock().unwrap().push(origin.clone());
        Ok(ContactUpserted {
            outcome: ContactOutcome::Created,
            contact_id: Some(Uuid::now_v7()),
            review_id: None,
            reason: None,
        })
    }

    async fn hold_contact(
        &self,
        origin: &FeedOrigin,
        _request: &UpsertContact,
    ) -> Result<(), FeedError> {
        self.holds.lock().unwrap().push(origin.clone());
        Ok(())
    }

    async fn upsert_entry(
        &self,
        origin: &FeedOrigin,
        request: UpsertEntry,
    ) -> Result<EntryUpserted, FeedError> {
        self.entries.lock().unwrap().push((origin.clone(), request));
        Ok(EntryUpserted {
            outcome: EntryOutcome::Updated,
            entry_id: Some(Uuid::now_v7()),
            review_id: None,
            reason: None,
            stage: None,
            written: Vec::new(),
            repeated: false,
        })
    }
}

fn setup_crm(pool: &PgPool, script: Script, crm: Arc<Crm>) -> Setup {
    let access = Arc::new(EntityAccessServiceImpl::new(PgAccessRepository::new(
        pool.clone(),
    )));
    let sandbox = Arc::new(Sandbox {
        service: OnceLock::new(),
        script,
        programs: Mutex::default(),
    });
    let tokens = Arc::new(ProcessRunTokens::new());
    let data = OpensIntake::default();
    let runs = Arc::new(
        WorkerRunServiceImpl::new(
            PgWorkerRepo::new(pool.clone()),
            PgRunRepo::new(pool.clone()),
            access.clone(),
            data.clone(),
            Meter::answering(charged()),
            tokens.clone(),
            sandbox.clone(),
        )
        .with_crm(crm.clone()),
    );
    sandbox.service.set(Arc::downgrade(&runs)).ok();
    Setup {
        workers: WorkerServiceImpl::new(PgWorkerRepo::new(pool.clone()), access, data.clone())
            .with_crm(crm),
        runs,
        sandbox,
        repo: PgWorkerRepo::new(pool.clone()),
        tokens,
        reads: data.reads.clone(),
        data,
    }
}

/// Contacts, and the Loans pipeline's stage and loan number.
fn feeds_loans() -> WorkerManifest {
    WorkerManifest {
        crm_contacts: true,
        pipelines: vec![DeclaredPipeline {
            pipeline_id: LOANS,
            fields: vec!["stage".to_owned(), "Loan Number".to_owned()],
            create: false,
            name: String::new(),
            field_ids: Vec::new(),
        }],
        ..WorkerManifest::default()
    }
}

async fn worker(setup: &Setup, manifest: WorkerManifest) -> Uuid {
    setup
        .workers
        .create(
            user("alice"),
            CreateWorker {
                name: "Loan feed".to_owned(),
                source: "export async function main() { return null; }".to_owned(),
                manifest,
                sharing: Some(WorkerSharing::Team),
                note: None,
            },
        )
        .await
        .unwrap()
        .id
}

fn entry(pipeline: Uuid, fields: &[(&str, Value)]) -> UpsertEntry {
    UpsertEntry {
        pipeline_id: pipeline,
        key_field: "Loan Number".to_owned(),
        fields: fields
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect::<BTreeMap<_, _>>(),
        ..UpsertEntry::default()
    }
}

fn outcome<T>(answer: Result<T, WorkerError>) -> Value {
    match answer {
        Ok(_) => json!("ok"),
        Err(WorkerError::Undeclared(text)) => json!({"undeclared": text}),
        Err(WorkerError::Refused(text)) => json!({"refused": text}),
        Err(other) => json!({"error": other.to_string()}),
    }
}

/// A program upserting `contacts` people, then each of `entries`.
fn feeds(contacts: usize, entries: Vec<UpsertEntry>) -> Script {
    Box::new(move |service, program| {
        let entries = entries.clone();
        Box::pin(async move {
            let mut answers = Vec::new();
            for _ in 0..contacts {
                answers.push(outcome(
                    service
                        .upsert_contact(
                            &program.token,
                            program.run_id,
                            UpsertContact {
                                phone: Some("303-555-0142".to_owned()),
                                // Each one is an opt-out.
                                do_not_contact: Some(DoNotContact::All(true)),
                                ..UpsertContact::default()
                            },
                        )
                        .await,
                ));
            }
            for entry in entries {
                answers.push(outcome(
                    service
                        .upsert_entry(&program.token, program.run_id, entry)
                        .await,
                ));
            }
            succeeded(json!(answers))
        })
    })
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../fixtures/teams.sql")
)]
async fn a_run_writes_only_what_its_manifest_declares(pool: PgPool) {
    let crm = Arc::new(Crm::default());
    let loan = ("Loan Number", json!("LN-1001"));
    let setup = setup_crm(
        &pool,
        feeds(
            1,
            vec![
                entry(LOANS, &[loan.clone(), ("Stage", json!("Approved"))]),
                // A pipeline the manifest does not name.
                entry(OTHER_PIPELINE, &[loan.clone()]),
                // A field it does not name, even with nothing to write.
                entry(LOANS, &[loan.clone(), ("Amount", json!(null))]),
                // Adding an entry, which it did not declare.
                UpsertEntry {
                    create: Some(NewEntryRecord {
                        record_id: Uuid::now_v7(),
                    }),
                    ..entry(LOANS, &[loan.clone()])
                },
                // A key field it does not name.
                UpsertEntry {
                    key_field: "Amount".to_owned(),
                    ..entry(LOANS, &[loan])
                },
            ],
        ),
        crm.clone(),
    );
    // Declares the pipeline, not contacts.
    let worker = worker(
        &setup,
        WorkerManifest {
            crm_contacts: false,
            ..feeds_loans()
        },
    )
    .await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    let answers = run.result.unwrap();
    let answers = answers.as_array().unwrap();
    assert!(answers[0]["undeclared"].is_string(), "{answers:?}");
    assert_eq!(answers[1], json!("ok"));
    for refused in &answers[2..] {
        assert!(refused["undeclared"].is_string(), "{answers:?}");
    }
    assert!(crm.contacts.lock().unwrap().is_empty());
    let entries = crm.entries.lock().unwrap();
    assert_eq!(entries.len(), 1);
    // Asked as the person the run acts for, on the worker's team.
    let (origin, request) = &entries[0];
    assert_eq!(origin.user, user("alice"));
    assert_eq!(origin.team, TEAM_A);
    assert_eq!(origin.worker_id, Some(worker));
    assert_eq!(origin.run_id, Some(run.id));
    assert_eq!(request.pipeline_id, LOANS);
    // And held to the columns that were approved, not to their names.
    assert_eq!(
        request.allowed_fields,
        Some(vec![STAGE_COLUMN, LOAN_COLUMN])
    );
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../fixtures/teams.sql")
)]
async fn a_teammates_run_writes_as_the_teammate(pool: PgPool) {
    let crm = Arc::new(Crm::default());
    let setup = setup_crm(&pool, feeds(1, Vec::new()), crm.clone());
    let worker = worker(&setup, feeds_loans()).await;
    let version = setup.repo.get_version(worker, 1).await.unwrap().unwrap();
    setup
        .repo
        .set_consent(
            worker,
            &user("bob"),
            &crate::domain::models::WorkerConsent {
                rights: version.manifest.rights(),
                approved_version: None,
            },
        )
        .await
        .unwrap();

    setup
        .runs
        .run(worker, RunAs::Caller(user("bob")), manual(json!(null)))
        .await
        .unwrap();

    let contacts = crm.contacts.lock().unwrap();
    assert_eq!(contacts.len(), 1);
    assert_eq!(contacts[0].user, user("bob"));
    assert_eq!(contacts[0].team, TEAM_A);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../fixtures/teams.sql")
)]
async fn a_run_stops_at_its_crm_write_limit(pool: PgPool) {
    let limit = usize::try_from(RunProfile::Interactive.max_crm_writes()).unwrap();
    let crm = Arc::new(Crm::default());
    let setup = setup_crm(
        &pool,
        feeds(
            limit,
            vec![entry(LOANS, &[("Loan Number", json!("LN-1001"))])],
        ),
        crm.clone(),
    );
    let worker = worker(&setup, feeds_loans()).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    let answers = run.result.unwrap();
    let answers = answers.as_array().unwrap();
    assert!(answers[..limit].iter().all(|answer| answer == &json!("ok")));
    // Contacts and entries share the one limit.
    assert!(answers[limit]["refused"].is_string(), "{answers:?}");
    assert_eq!(crm.contacts.lock().unwrap().len(), limit);
    assert!(crm.entries.lock().unwrap().is_empty());
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../fixtures/teams.sql")
)]
async fn a_worker_stops_at_its_days_crm_writes_across_runs(pool: PgPool) {
    let crm = Arc::new(Crm::default());
    let setup = setup_crm(&pool, feeds(2, Vec::new()), crm.clone());
    let worker = worker(&setup, feeds_loans()).await;
    // Earlier runs today left room for one more write.
    sqlx::query(
        "INSERT INTO worker_crm_days (worker_id, day, writes)
         VALUES ($1, (now() AT TIME ZONE 'UTC')::date, $2)",
    )
    .bind(worker)
    .bind(WORKER_CRM_WRITES_PER_DAY - 1)
    .execute(&pool)
    .await
    .unwrap();

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    let answers = run.result.unwrap();
    assert_eq!(answers[0], json!("ok"));
    // The refusal says what did happen: the opt-out was stored.
    assert!(
        answers[1]["refused"]
            .as_str()
            .is_some_and(|text| text.starts_with("The do not contact was stored.")),
        "{answers}"
    );
    assert_eq!(crm.contacts.lock().unwrap().len(), 1);
    // The opt-out on the refused call was stored all the same: a used-up
    // day never turns one away.
    assert_eq!(crm.holds.lock().unwrap().len(), 2);
    let writes: i32 = sqlx::query_scalar("SELECT writes FROM worker_crm_days WHERE worker_id = $1")
        .bind(worker)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(writes, WORKER_CRM_WRITES_PER_DAY);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../fixtures/teams.sql")
)]
async fn saving_checks_each_pipeline_and_names_what_a_person_allows(pool: PgPool) {
    let setup = setup_crm(&pool, returns_input(), Arc::new(Crm::default()));
    let create = |manifest: WorkerManifest| {
        setup.workers.create(
            user("alice"),
            CreateWorker {
                name: "Loan feed".to_owned(),
                source: "export async function main() { return null; }".to_owned(),
                manifest,
                sharing: None,
                note: None,
            },
        )
    };
    let declares = |pipeline: Uuid, fields: &[&str]| WorkerManifest {
        pipelines: vec![DeclaredPipeline {
            pipeline_id: pipeline,
            fields: fields.iter().map(|field| (*field).to_owned()).collect(),
            create: true,
            name: "whatever the code says".to_owned(),
            // Whatever is sent here is replaced on save.
            field_ids: vec![Uuid::from_u128(0xbad)],
        }],
        ..WorkerManifest::default()
    };

    // Another team's pipeline, a field the pipeline does not have, and no
    // fields at all are each refused, and nothing is saved.
    for refused in [
        declares(TEAM_B_PIPELINE, &["Stage"]),
        declares(LOANS, &["Stage", "Borrower SSN"]),
        declares(LOANS, &[]),
    ] {
        assert!(matches!(
            create(refused).await,
            Err(WorkerError::Invalid(_))
        ));
    }

    // The pipeline's own name and its fields' own spelling are what is kept
    // and shown, whatever the code sent.
    let saved = create(declares(LOANS, &[" stage ", "LOAN NUMBER", "Stage"]))
        .await
        .unwrap();
    assert_eq!(
        saved.manifest.pipelines,
        vec![DeclaredPipeline {
            pipeline_id: LOANS,
            fields: vec!["Stage".to_owned(), "Loan Number".to_owned()],
            create: true,
            name: "Loans".to_owned(),
            field_ids: vec![STAGE_COLUMN, LOAN_COLUMN],
        }]
    );
}

#[test]
fn an_allowance_covers_exactly_the_contacts_pipelines_and_fields_it_saw() {
    let seen = feeds_loans().rights();
    // The same rights in another order and spelling are the same rights.
    let mut same = feeds_loans();
    same.pipelines[0].fields = vec!["LOAN NUMBER".to_owned(), "Stage".to_owned()];
    same.pipelines[0].name = "Loans".to_owned();
    assert_eq!(same.rights(), seen);

    let mut more_fields = feeds_loans();
    more_fields.pipelines[0].fields.push("Amount".to_owned());
    let mut adds_entries = feeds_loans();
    adds_entries.pipelines[0].create = true;
    let mut another_pipeline = feeds_loans();
    another_pipeline.pipelines[0].pipeline_id = OTHER_PIPELINE;
    let mut other_columns = feeds_loans();
    other_columns.pipelines[0].field_ids = vec![STAGE_COLUMN];
    let no_contacts = WorkerManifest {
        crm_contacts: false,
        ..feeds_loans()
    };
    for changed in [
        more_fields,
        adds_entries,
        another_pipeline,
        other_columns,
        no_contacts,
    ] {
        assert_ne!(changed.rights(), seen);
    }
}

#[test]
fn a_manifest_states_contacts_and_pipelines_in_json() {
    let manifest: WorkerManifest = serde_json::from_value(json!({
        "crmContacts": true,
        "pipelines": [{"pipelineId": LOANS, "fields": ["Stage"], "create": true}],
    }))
    .unwrap();
    assert!(manifest.crm_contacts);
    assert_eq!(manifest.pipeline(LOANS).unwrap().fields, ["Stage"]);
    assert!(manifest.pipeline(LOANS).unwrap().create);
    assert!(manifest.pipeline(OTHER_PIPELINE).is_none());
    // A manifest saved before these existed declares neither.
    let before: WorkerManifest =
        serde_json::from_value(json!({"reads": [], "writes": []})).unwrap();
    assert!(!before.crm_contacts && before.pipelines.is_empty());
    // A code project's manifest file takes them too.
    let strict = crate::domain::project::strict_manifest(json!({
        "crmContacts": true,
        "pipelines": [{"pipelineId": LOANS, "fields": ["Stage"]}],
    }))
    .unwrap();
    assert!(strict.crm_contacts);
    assert_eq!(strict.pipelines.len(), 1);
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures("../../../../fixtures/teams.sql")
)]
async fn one_field_in_two_spellings_is_refused_before_the_key_lock(pool: PgPool) {
    let crm = Arc::new(Crm::default());
    let setup = setup_crm(
        &pool,
        feeds(
            0,
            vec![entry(
                LOANS,
                &[("Loan Number", json!(null)), ("loan number", json!("A1"))],
            )],
        ),
        crm.clone(),
    );
    let worker = worker(&setup, feeds_loans()).await;

    let run = setup
        .runs
        .run(worker, RunAs::Caller(user("alice")), manual(json!(null)))
        .await
        .unwrap();

    let answers = run.result.unwrap();
    assert!(answers[0]["error"].is_string(), "{answers}");
    assert!(crm.entries.lock().unwrap().is_empty());
}

#[test]
fn the_tool_text_itself_warns_about_outside_ids() {
    assert!(
        crate::inbound::toolset::CODE_REFERENCE
            .contains("Never fill upsertContact's `external` from input a stranger can type")
    );
}
