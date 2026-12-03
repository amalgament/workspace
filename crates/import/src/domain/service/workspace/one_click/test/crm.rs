//! A one-click CRM import end to end against the real ledger: a synthetic
//! CRM planned and written into a fake team CRM, then imported again to
//! prove a rerun adds only what is new.

use std::collections::HashMap;

use import_crm::model::{
    Company, Contact, CrmConnections, CrmError, Deal, Owner, Pipeline, Property, Snapshot, Stage,
};

use super::*;
use crate::domain::models::CrmChoices;
use crate::domain::ports::{CrmEntryRecord, CrmWriteError, CrmWriter, NewCrmPipeline};
use crate::domain::service::workspace::PLAN_CHANGED;

mod composio;

struct Crm(Mutex<Snapshot>);

/// A CRM with something to choose: counts each preview it is asked for.
struct Previewing(std::sync::atomic::AtomicUsize);

#[async_trait::async_trait]
impl CrmConnections for Previewing {
    async fn snapshot(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &import_crm::model::ReadOptions,
        _: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> std::result::Result<Snapshot, CrmError> {
        Ok(crm())
    }
    async fn preview(
        &self,
        _: &MacroUserIdStr<'static>,
    ) -> std::result::Result<Option<import_crm::model::CrmPreview>, CrmError> {
        let reads = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        Ok(Some(import_crm::model::CrmPreview {
            contacts: import_crm::model::Count {
                found: reads,
                more: false,
            },
            deals: import_crm::model::Count {
                found: 0,
                more: false,
            },
            pipelines: 0,
            custom_fields: Vec::new(),
            notes_and_tasks: false,
        }))
    }
}

#[async_trait::async_trait]
impl CrmConnections for Crm {
    async fn snapshot(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &import_crm::model::ReadOptions,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> std::result::Result<Snapshot, CrmError> {
        let snapshot = self.0.lock().unwrap().clone();
        progress(snapshot.records(), snapshot.pipelines.len());
        Ok(snapshot)
    }
}

type Entry = (Uuid, CrmEntryRecord, Vec<(String, String)>);

/// The team CRM: companies by domain, contacts by email, pipelines and
/// entries. A Close date it cannot read is refused, as the CRM refuses a
/// value its field cannot hold.
#[derive(Default)]
struct TeamCrm {
    teammates: Vec<String>,
    companies: Mutex<HashMap<String, Uuid>>,
    contacts: Mutex<HashMap<String, Uuid>>,
    pipelines: Mutex<Vec<(Uuid, NewCrmPipeline)>>,
    entries: Mutex<Vec<Entry>>,
    /// Contact properties set, by contact.
    properties: Mutex<Vec<(Uuid, Vec<(String, String)>)>>,
    /// Do-not-contact recorded, by source, with the contacts that existed
    /// when it was: a contact's must be recorded before it is created.
    do_not_contact: Mutex<Vec<(String, import_crm::model::DoNotContact, usize)>>,
}

#[async_trait::async_trait]
impl CrmWriter for TeamCrm {
    async fn record_do_not_contact(
        &self,
        _: &MacroUserIdStr<'static>,
        source: &str,
        dnd: &import_crm::model::DoNotContact,
    ) -> std::result::Result<(), CrmWriteError> {
        let existing = self.contacts.lock().unwrap().len();
        self.do_not_contact
            .lock()
            .unwrap()
            .push((source.to_owned(), dnd.clone(), existing));
        Ok(())
    }

    async fn teammate_emails(&self, _: &MacroUserIdStr<'static>) -> anyhow::Result<Vec<String>> {
        Ok(self.teammates.clone())
    }

    async fn create_pipeline(
        &self,
        _: &MacroUserIdStr<'static>,
        pipeline: &NewCrmPipeline,
    ) -> std::result::Result<Uuid, CrmWriteError> {
        let id = Uuid::now_v7();
        self.pipelines.lock().unwrap().push((id, pipeline.clone()));
        Ok(id)
    }

    async fn company_domains(
        &self,
        _: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<HashMap<String, Uuid>> {
        Ok(self.companies.lock().unwrap().clone())
    }

    async fn create_company(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
        domain: &str,
    ) -> std::result::Result<Uuid, CrmWriteError> {
        let mut companies = self.companies.lock().unwrap();
        assert!(!companies.contains_key(domain), "{domain} created twice");
        let id = Uuid::now_v7();
        companies.insert(domain.to_owned(), id);
        Ok(id)
    }

    async fn contact(
        &self,
        _: &MacroUserIdStr<'static>,
        _: &str,
        email: &str,
        _: Uuid,
    ) -> std::result::Result<Uuid, CrmWriteError> {
        Ok(*self
            .contacts
            .lock()
            .unwrap()
            .entry(email.to_owned())
            .or_insert_with(Uuid::now_v7))
    }

    async fn set_contact_properties(
        &self,
        _: &MacroUserIdStr<'static>,
        contact: Uuid,
        values: &[(String, String)],
    ) -> std::result::Result<(), CrmWriteError> {
        self.properties
            .lock()
            .unwrap()
            .push((contact, values.to_vec()));
        Ok(())
    }

    async fn add_entry(
        &self,
        _: &MacroUserIdStr<'static>,
        pipeline: Uuid,
        record: CrmEntryRecord,
        values: &[(String, String)],
        once: bool,
    ) -> std::result::Result<Option<String>, CrmWriteError> {
        if values
            .iter()
            .any(|(name, value)| name == "Close date" && value == "someday")
        {
            return Err(CrmWriteError::Refused("Close date takes a date".into()));
        }
        let mut entries = self.entries.lock().unwrap();
        if once
            && entries
                .iter()
                .any(|(other, tracked, _)| *other == pipeline && *tracked == record)
        {
            return Ok(None);
        }
        entries.push((pipeline, record, values.to_vec()));
        Ok(Some(Uuid::now_v7().to_string()))
    }
}

fn id(value: &str) -> ObjectId {
    ObjectId::parse(value).unwrap()
}

fn deal(key: &str, name: &str, close: &str) -> Deal {
    Deal {
        id: id(key),
        name: name.into(),
        pipeline: Some(id("sales")),
        stage: Some(id("won")),
        amount: Some(500.0),
        currency: None,
        close_date: Some(close.into()),
        status: None,
        owner: Some(id("o1")),
        companies: vec![id("c1")],
        contacts: Vec::new(),
        url: None,
        properties: vec![Property {
            label: "Quarter".into(),
            value: "Q2".into(),
        }],
    }
}

fn crm() -> Snapshot {
    Snapshot {
        account: "portal-1".into(),
        owners: vec![Owner {
            id: id("o1"),
            name: "Owner".into(),
            email: Some("crm-owner@example.com".into()),
        }],
        companies: vec![Company {
            id: id("c1"),
            name: "Acme".into(),
            domain: Some("acme.example".into()),
            owner: Some(id("o1")),
            url: None,
            properties: vec![Property {
                label: "Tier".into(),
                value: "Gold".into(),
            }],
        }],
        contacts: vec![
            Contact {
                id: id("p1"),
                name: Some("Wile".into()),
                email: Some("wile@acme.example".into()),
                companies: vec![id("c1")],
                owner: None,
                url: None,
                properties: Vec::new(),
                do_not_contact: None,
            },
            Contact {
                id: id("p2"),
                name: Some("No Email".into()),
                email: None,
                companies: Vec::new(),
                owner: None,
                url: None,
                properties: Vec::new(),
                do_not_contact: None,
            },
        ],
        pipelines: vec![Pipeline {
            id: id("sales"),
            name: "Sales".into(),
            stages: vec![Stage {
                id: id("won"),
                name: "Won".into(),
            }],
        }],
        deals: vec![deal("d1", "Restock", "2026-03-31")],
        warnings: Vec::new(),
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_crm_comes_over_one_to_one_and_a_rerun_adds_only_what_is_new(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "crm-owner", team).await;
    let mut harness = harness(&pool, Vec::new());
    let source = Arc::new(Crm(Mutex::new(crm())));
    let writer = Arc::new(TeamCrm {
        teammates: vec!["crm-owner@example.com".into()],
        ..TeamCrm::default()
    });
    harness.service = harness.service.clone().with_crm_connections(
        vec![(ImportSource::Hubspot, source.clone())],
        writer.clone(),
    );

    let report = harness
        .import_everything(&owner, ImportSource::Hubspot)
        .await;
    assert_eq!(harness.model.calls.load(Ordering::SeqCst), 0, "no model");
    assert_eq!(report.status, Some(RunStatus::Completed));
    assert_eq!(
        (
            report.pipelines,
            report.companies,
            report.contacts,
            report.deals
        ),
        (3, 1, 2, 1),
        "the pipeline, the company list, and the table of contacts without email"
    );
    assert_eq!(report.imported, 7);
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(
        *harness.writer.databases.lock().unwrap(),
        ["HubSpot contacts without email"],
        "the contact without an email is a row of its table"
    );
    assert_eq!(
        harness.writer.row_texts.lock().unwrap().clone(),
        [vec!["No Email".to_owned(), "p2".to_owned()]]
    );

    let pipelines = writer.pipelines.lock().unwrap().clone();
    let names: Vec<&str> = pipelines.iter().map(|(_, p)| p.name.as_str()).collect();
    // Pipelines are written in the ledger's order, which does not order
    // rows staged together.
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, ["HubSpot companies", "Sales"], "no contact record list");
    let by_name = |name: &str| {
        pipelines
            .iter()
            .find(|(_, pipeline)| pipeline.name == name)
            .unwrap()
            .clone()
    };
    assert!(
        pipelines.iter().all(|(_, pipeline)| pipeline.team),
        "shared with the team"
    );
    let sales = by_name("Sales").0;
    assert_eq!(by_name("Sales").1.stages, ["Won"]);
    let acme = writer.companies.lock().unwrap()["acme.example"];
    let entries = writer.entries.lock().unwrap().clone();
    let restock = entries
        .iter()
        .find(|(pipeline, _, _)| *pipeline == sales)
        .unwrap();
    assert_eq!(restock.1, CrmEntryRecord::Id(acme));
    for value in [
        ("Deal", "Restock"),
        ("Stage", "Won"),
        ("Revenue", "500"),
        ("Quarter", "Q2"),
        ("Owner", "crm-owner@example.com"),
    ] {
        assert!(
            restock
                .2
                .contains(&(value.0.to_owned(), value.1.to_owned())),
            "{value:?} in {:?}",
            restock.2
        );
    }
    let company_entry = entries
        .iter()
        .find(|(pipeline, _, _)| *pipeline == by_name("HubSpot companies").0)
        .unwrap();
    assert!(company_entry.2.contains(&("Tier".into(), "Gold".into())));
    assert_eq!(
        writer.contacts.lock().unwrap().keys().collect::<Vec<_>>(),
        ["wile@acme.example"]
    );
    let rows = ledger(&harness.service, &owner, ImportSource::Hubspot).await;
    assert!(
        rows.iter()
            .filter(|row| row.status == ImportStatus::Imported)
            .all(|row| row.team_id == Some(team) && row.initiator == Initiator::OneClick)
    );

    // A deal added since, whose close date the CRM cannot read: the rerun
    // writes only it, with its values as text, and nothing else again.
    source
        .0
        .lock()
        .unwrap()
        .deals
        .push(deal("d2", "Renewal", "someday"));
    let entries_before = writer.entries.lock().unwrap().len();
    let report = harness
        .import_everything(&owner, ImportSource::Hubspot)
        .await;
    assert_eq!(report.status, Some(RunStatus::Completed));
    assert_eq!(
        writer.pipelines.lock().unwrap().len(),
        2,
        "no pipeline twice"
    );
    assert_eq!(
        writer.companies.lock().unwrap().len(),
        1,
        "no company twice"
    );
    let entries = writer.entries.lock().unwrap().clone();
    assert_eq!(entries.len(), entries_before + 1, "only the new deal");
    let renewal = &entries[entries_before];
    assert_eq!(renewal.0, sales);
    assert!(renewal.2.contains(&("Deal".into(), "Renewal".into())));
    let details = renewal
        .2
        .iter()
        .find(|(name, _)| name == "Details")
        .map(|(_, value)| value.as_str())
        .unwrap();
    assert!(details.contains("Close date: someday"), "{details}");
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(
        harness.writer.databases.lock().unwrap().len(),
        1,
        "no table twice"
    );
}

/// A rerun reuses the table of contacts without email made before and
/// appends a row for each such contact that appeared since, never one
/// twice: a contact is not marked imported into a table that lacks it.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_rerun_appends_new_contacts_without_email_to_the_table(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "crm-owner", team).await;
    let mut harness = harness(&pool, Vec::new());
    let source = Arc::new(Crm(Mutex::new(crm())));
    let writer = Arc::new(TeamCrm {
        teammates: vec!["crm-owner@example.com".into()],
        ..TeamCrm::default()
    });
    harness.service = harness.service.clone().with_crm_connections(
        vec![(ImportSource::Hubspot, source.clone())],
        writer.clone(),
    );
    let report = harness
        .import_everything(&owner, ImportSource::Hubspot)
        .await;
    assert_eq!(report.status, Some(RunStatus::Completed));

    source.0.lock().unwrap().contacts.push(Contact {
        id: id("p3"),
        name: Some("Also No Email".into()),
        email: None,
        companies: Vec::new(),
        owner: None,
        url: None,
        properties: Vec::new(),
        do_not_contact: None,
    });
    let report = harness
        .import_everything(&owner, ImportSource::Hubspot)
        .await;

    assert_eq!(report.status, Some(RunStatus::Completed));
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(
        harness.writer.databases.lock().unwrap().len(),
        1,
        "no table twice"
    );
    assert_eq!(
        harness.writer.row_texts.lock().unwrap().clone(),
        [
            vec!["No Email".to_owned(), "p2".to_owned()],
            vec!["Also No Email".to_owned(), "p3".to_owned()],
        ],
        "only the new contact's row is appended"
    );
    let rows = ledger(&harness.service, &owner, ImportSource::Hubspot).await;
    assert!(
        rows.iter()
            .any(|row| row.foreign_id.ends_with("p3") && row.status == ImportStatus::Imported),
        "{rows:?}"
    );
}

/// A teammate importing the same CRM reuses the shared table of contacts
/// without email a teammate made, and the contacts without email that
/// appeared since get their rows in it: none is marked imported into a
/// table that lacks it, and no row is written twice.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_teammate_reusing_the_shared_table_appends_new_contacts(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "crm-owner", team).await;
    let teammate = member(&pool, "crm-teammate", team).await;
    let mut harness = harness(&pool, Vec::new());
    let source = Arc::new(Crm(Mutex::new(crm())));
    let writer = Arc::new(TeamCrm {
        teammates: vec![
            "crm-owner@example.com".into(),
            "crm-teammate@example.com".into(),
        ],
        ..TeamCrm::default()
    });
    harness.service = harness.service.clone().with_crm_connections(
        vec![(ImportSource::Hubspot, source.clone())],
        writer.clone(),
    );
    let report = harness
        .import_everything(&owner, ImportSource::Hubspot)
        .await;
    assert_eq!(report.status, Some(RunStatus::Completed));

    source.0.lock().unwrap().contacts.push(Contact {
        id: id("p3"),
        name: Some("Also No Email".into()),
        email: None,
        companies: Vec::new(),
        owner: None,
        url: None,
        properties: Vec::new(),
        do_not_contact: None,
    });
    let report = harness
        .import_everything(&teammate, ImportSource::Hubspot)
        .await;

    assert_eq!(report.status, Some(RunStatus::Completed));
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(
        harness.writer.databases.lock().unwrap().len(),
        1,
        "the shared table is reused"
    );
    assert_eq!(
        harness.writer.row_texts.lock().unwrap().clone(),
        [
            vec!["No Email".to_owned(), "p2".to_owned()],
            vec!["Also No Email".to_owned(), "p3".to_owned()],
        ],
        "only the new contact's row is appended"
    );
}

/// GoHighLevel goes through the same CRM path: its rows are keyed by the
/// location, and its tags and notes become text fields on the contact.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_gohighlevel_location_imports_as_a_crm(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "crm-owner", team).await;
    let mut harness = harness(&pool, Vec::new());
    let mut snapshot = crm();
    snapshot.account = "loc_test1".into();
    let snapshot_email = snapshot.contacts[0].email.clone().unwrap().to_lowercase();
    snapshot.contacts[0].properties = vec![
        Property {
            label: "Tags".into(),
            value: "refi".into(),
        },
        Property {
            label: "Notes".into(),
            value: "2026-03-02: Prefers a 15 year term.".into(),
        },
    ];
    let writer = Arc::new(TeamCrm {
        teammates: vec!["crm-owner@example.com".into()],
        ..TeamCrm::default()
    });
    harness.service = harness.service.clone().with_crm_connections(
        vec![(
            ImportSource::Gohighlevel,
            Arc::new(Crm(Mutex::new(snapshot))),
        )],
        writer.clone(),
    );

    let report = harness
        .import_everything(&owner, ImportSource::Gohighlevel)
        .await;
    assert_eq!(report.status, Some(RunStatus::Completed));
    assert_eq!(report.imported, 7, "no contact record list");

    let pipelines = writer.pipelines.lock().unwrap().clone();
    let mut names: Vec<&str> = pipelines.iter().map(|(_, p)| p.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["GoHighLevel companies", "Sales"],
        "no GoHighLevel contacts pipeline"
    );
    let properties = writer.properties.lock().unwrap().clone();
    let wile = writer.contacts.lock().unwrap()[snapshot_email.as_str()];
    let (_, values) = properties
        .iter()
        .find(|(contact, _)| *contact == wile)
        .unwrap();
    for value in [
        ("Tags", "refi"),
        ("Notes", "2026-03-02: Prefers a 15 year term."),
    ] {
        assert!(
            values.contains(&(value.0.to_owned(), value.1.to_owned())),
            "{value:?} in {values:?}"
        );
    }
    let rows = ledger(&harness.service, &owner, ImportSource::Gohighlevel).await;
    assert!(!rows.is_empty());
    assert!(
        rows.iter().all(|row| row.foreign_id.contains("loc_test1")),
        "every key names the location"
    );
}

/// Do-not-contact is recorded before a contact is created, for every
/// contact the CRM states it for, including one without an email (its
/// phones are held before its row in the table is written).
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn do_not_contact_is_recorded_before_each_contact_exists(pool: PgPool) {
    use import_crm::model::{ContactChannel, ContactPermission, DoNotContact};
    let team = Uuid::now_v7();
    let owner = member(&pool, "crm-dnd-owner", team).await;
    let mut harness = harness(&pool, Vec::new());
    let mut snapshot = crm();
    snapshot.account = "loc_test1".into();
    let unknown = |emails: Vec<&str>, phones: Vec<&str>| DoNotContact {
        emails: emails.into_iter().map(str::to_owned).collect(),
        phones: phones.into_iter().map(str::to_owned).collect(),
        channels: vec![(ContactChannel::Sms, ContactPermission::Blocked)],
    };
    let first_email = snapshot.contacts[0].email.clone().unwrap();
    snapshot.contacts[0].do_not_contact = Some(unknown(vec![&first_email], vec!["+15550100001"]));
    let mut no_email = snapshot.contacts[0].clone();
    no_email.id = id("c-no-email");
    no_email.email = None;
    no_email.do_not_contact = Some(unknown(Vec::new(), vec!["+15550100002"]));
    snapshot.contacts.push(no_email);
    let writer = Arc::new(TeamCrm::default());
    harness.service = harness.service.clone().with_crm_connections(
        vec![(
            ImportSource::Gohighlevel,
            Arc::new(Crm(Mutex::new(snapshot))),
        )],
        writer.clone(),
    );

    harness
        .import_everything(&owner, ImportSource::Gohighlevel)
        .await;
    let recorded = writer.do_not_contact.lock().unwrap().clone();
    let first = recorded
        .iter()
        .find(|(_, dnd, _)| dnd.emails == vec![first_email.clone()])
        .expect("recorded for the contact");
    assert_eq!(first.0, "gohighlevel");
    assert!(
        !writer.contacts.lock().unwrap().is_empty(),
        "the contact was created"
    );
    assert!(
        recorded.iter().all(|(_, dnd, existing)| {
            dnd.emails.is_empty() || *existing < writer.contacts.lock().unwrap().len()
        }),
        "recorded before its contact existed"
    );
    assert!(
        recorded
            .iter()
            .any(|(_, dnd, _)| dnd.phones == vec!["+15550100002".to_owned()]),
        "a contact without an email still has its phones held"
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_crm_import_needs_a_team(pool: PgPool) {
    let mut harness = harness(&pool, Vec::new());
    harness.service = harness.service.clone().with_crm_connections(
        vec![(ImportSource::Pipedrive, Arc::new(Crm(Mutex::new(crm()))))],
        Arc::new(TeamCrm::default()),
    );
    let loner = MacroUserIdStr::parse_from_str("macro|crm-loner@example.com")
        .unwrap()
        .into_owned();
    let refused = harness
        .service
        .import_everything(&loner, ImportSource::Pipedrive, None)
        .await;
    assert!(
        matches!(refused, Err(ImportError::NotReady(_))),
        "{refused:?}"
    );
}

/// With do-not-contact enforced at every send path, GoHighLevel imports in
/// one click like any CRM.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn gohighlevel_imports_now_that_do_not_contact_is_enforced(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "crm-ghl-open", team).await;
    let mut harness = harness(&pool, Vec::new());
    let writer = Arc::new(TeamCrm::default());
    harness.service = harness.service.clone().with_crm_connections(
        vec![(ImportSource::Gohighlevel, Arc::new(Crm(Mutex::new(crm()))))],
        writer.clone(),
    );
    let report = harness
        .import_everything(&owner, ImportSource::Gohighlevel)
        .await;
    assert_eq!(report.status, Some(RunStatus::Completed), "{report:?}");
    assert!(!writer.contacts.lock().unwrap().is_empty());
}

/// A preview costs provider reads and is free to the caller, so asking
/// again within a few minutes reads the CRM once; later it reads again.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_preview_is_read_once_in_a_few_minutes(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "crm-preview", team).await;
    let mut harness = harness(&pool, Vec::new());
    let reader = Arc::new(Previewing(std::sync::atomic::AtomicUsize::new(0)));
    harness.service = harness.service.clone().with_crm_connections(
        vec![(ImportSource::Hubspot, reader.clone())],
        Arc::new(TeamCrm::default()),
    );
    let reads = || reader.0.load(std::sync::atomic::Ordering::SeqCst);
    // Through the tool's entry point once (the team check reads the
    // database), then the cache itself with the clock held still.
    WorkspaceImporter::preview_crm(&harness.service, &owner, ImportSource::Hubspot)
        .await
        .unwrap();
    assert_eq!(reads(), 1);
    tokio::time::pause();
    let scoped = harness.service.scoped(ImportSource::Hubspot);
    for _ in 0..2 {
        scoped.read_crm_preview(&owner).await.unwrap();
    }
    assert_eq!(reads(), 1, "answered from memory");
    tokio::time::advance(crate::domain::service::crm_workspace::PREVIEW_FRESH).await;
    scoped.read_crm_preview(&owner).await.unwrap();
    assert_eq!(reads(), 2, "read again once stale");
}

/// Plan `source` reviewed for `owner` with `service` and wait for the plan.
async fn reviewed_plan(
    service: &Service,
    owner: &MacroUserIdStr<'static>,
    source: ImportSource,
) -> Service {
    reviewed_plan_with(
        service,
        owner,
        source,
        import_crm::model::ReadOptions::default(),
    )
    .await
}

/// [`reviewed_plan`], choosing what the plan copies.
async fn reviewed_plan_with(
    service: &Service,
    owner: &MacroUserIdStr<'static>,
    source: ImportSource,
    options: import_crm::model::ReadOptions,
) -> Service {
    let tracker = TaskTracker::new();
    let service = service
        .clone()
        .with_job_shutdown(CancellationToken::new(), tracker.clone());
    service
        .prepare_crm_import(
            owner,
            source,
            Some(NotionSharing::Team),
            options,
            std::time::Duration::ZERO,
        )
        .await
        .unwrap();
    tracker.close();
    tracker.wait().await;
    service
}

/// A person's own approval (the approval page) writes a ready reviewed
/// plan; with nothing waiting, or a one-click run, it is refused.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_person_approves_a_ready_crm_plan_and_only_a_ready_one(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "crm-approver", team).await;
    let mut harness = harness(&pool, Vec::new());
    let writer = Arc::new(TeamCrm::default());
    harness.service = harness.service.clone().with_crm_connections(
        vec![(ImportSource::Hubspot, Arc::new(Crm(Mutex::new(crm()))))],
        writer.clone(),
    );
    let refused = harness
        .service
        .approve_plan(&owner, ImportSource::Hubspot, Uuid::now_v7())
        .await;
    assert!(
        matches!(refused, Err(ImportError::NotReady(_))),
        "nothing planned"
    );

    let service = reviewed_plan(&harness.service, &owner, ImportSource::Hubspot).await;
    let ready = service
        .workspace_import_report(&owner, ImportSource::Hubspot)
        .await
        .unwrap();
    assert_eq!(
        ready.status,
        Some(RunStatus::Ready),
        "it waits for approval"
    );
    assert!(ready.review_id.is_none(), "no agent review presented it");
    assert!(
        writer.contacts.lock().unwrap().is_empty(),
        "nothing written yet"
    );

    let tracker = TaskTracker::new();
    let service = service
        .clone()
        .with_job_shutdown(CancellationToken::new(), tracker.clone());
    let plan = ready.plan_id.expect("a ready plan has an id");
    service
        .approve_plan(&owner, ImportSource::Hubspot, plan)
        .await
        .unwrap();
    tracker.close();
    tracker.wait().await;
    let done = service
        .workspace_import_report(&owner, ImportSource::Hubspot)
        .await
        .unwrap();
    assert_eq!(done.status, Some(RunStatus::Completed), "{done:?}");
    assert!(
        !writer.contacts.lock().unwrap().is_empty(),
        "written once approved"
    );
    // A second approval finds nothing waiting.
    assert!(matches!(
        service
            .approve_plan(&owner, ImportSource::Hubspot, plan)
            .await,
        Err(ImportError::NotReady(_))
    ));
}

/// An approval names the plan the person was shown: a plan re-staged with
/// other choices in the meantime is refused, and only its own id approves
/// it. The report shows the choices the plan will apply.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_approval_of_a_replaced_plan_is_refused(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "crm-restaged", team).await;
    let mut harness = harness(&pool, Vec::new());
    let writer = Arc::new(TeamCrm::default());
    harness.service = harness.service.clone().with_crm_connections(
        vec![(ImportSource::Hubspot, Arc::new(Crm(Mutex::new(crm()))))],
        writer.clone(),
    );
    let service = reviewed_plan(&harness.service, &owner, ImportSource::Hubspot).await;
    let shown = service
        .workspace_import_report(&owner, ImportSource::Hubspot)
        .await
        .unwrap();
    let shown_plan = shown.plan_id.expect("a ready plan has an id");
    assert_eq!(
        shown.crm_choices,
        Some(CrmChoices::default()),
        "the page shows what the plan copies"
    );

    let chosen = import_crm::model::ReadOptions {
        custom_fields: vec!["loan_amount".into()],
        notes_and_tasks: true,
    };
    let service = reviewed_plan_with(&service, &owner, ImportSource::Hubspot, chosen).await;
    let restaged = service
        .workspace_import_report(&owner, ImportSource::Hubspot)
        .await
        .unwrap();
    assert_eq!(restaged.status, Some(RunStatus::Ready));
    let restaged_plan = restaged.plan_id.expect("a ready plan has an id");
    assert_ne!(restaged_plan, shown_plan, "a re-staged plan is a new plan");
    assert_eq!(
        restaged.crm_choices,
        Some(CrmChoices {
            custom_fields: vec!["loan_amount".into()],
            notes_and_tasks: true,
        })
    );

    let refused = service
        .approve_plan(&owner, ImportSource::Hubspot, shown_plan)
        .await;
    assert!(
        matches!(refused, Err(ImportError::NotReady(text)) if text == PLAN_CHANGED),
        "{refused:?}"
    );
    assert!(
        writer.contacts.lock().unwrap().is_empty(),
        "nothing written"
    );
    let still = service
        .workspace_import_report(&owner, ImportSource::Hubspot)
        .await
        .unwrap();
    assert_eq!(
        still.status,
        Some(RunStatus::Ready),
        "the new plan still waits"
    );
    assert!(still.review_id.is_none(), "the refusal attached nothing");
    // The statement that starts the write checks the plan id itself, so an
    // approval racing a re-stage past the report check is still refused.
    let repo = service.scoped(ImportSource::Hubspot).repo;
    assert!(
        !repo
            .start_planned_write(&owner, ImportSource::Hubspot, shown_plan, true)
            .await
            .unwrap(),
        "the old plan's id does not start the write"
    );

    let tracker = TaskTracker::new();
    let service = service
        .clone()
        .with_job_shutdown(CancellationToken::new(), tracker.clone());
    service
        .approve_plan(&owner, ImportSource::Hubspot, restaged_plan)
        .await
        .unwrap();
    tracker.close();
    tracker.wait().await;
    assert!(
        !writer.contacts.lock().unwrap().is_empty(),
        "its own id approves it"
    );
}

/// A review an agent presented, approved from the approval page, starts
/// its write only in the statement that checks the plan id, like a
/// person's own approval.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_review_approved_from_the_page_starts_only_for_its_plan(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "crm-reviewed-page", team).await;
    let mut harness = harness(&pool, Vec::new());
    let writer = Arc::new(TeamCrm::default());
    harness.service = harness.service.clone().with_crm_connections(
        vec![(ImportSource::Hubspot, Arc::new(Crm(Mutex::new(crm()))))],
        writer.clone(),
    );
    let service = reviewed_plan(&harness.service, &owner, ImportSource::Hubspot).await;
    let session = Uuid::now_v7();
    sqlx::query!(
        r#"INSERT INTO agent_session (id, owner_id, bot_id, harness, model, workspace, for_warming) VALUES ($1, $2, '00000000-0000-0000-0000-00000000a2a2', 'macro-inmem', 'test-model', '/workspace', false)"#,
        session,
        owner.as_ref(),
    )
    .execute(&pool)
    .await
    .unwrap();
    let review = Uuid::now_v7();
    sqlx::query!(
        r#"INSERT INTO agent_session_review (id, agent_session_id, record) VALUES ($1, $2, '{}'::jsonb)"#,
        review,
        session,
    )
    .execute(&pool)
    .await
    .unwrap();
    service
        .attach_workspace_review(
            &owner,
            ImportSource::Hubspot,
            review,
            agent_session::domain::model::AgentSessionId::new_from_uuid(session),
        )
        .await
        .unwrap();
    let shown = service
        .workspace_import_report(&owner, ImportSource::Hubspot)
        .await
        .unwrap();
    assert_eq!(
        shown.review_id,
        Some(review),
        "the plan is presented by the review"
    );
    let plan = shown.plan_id.expect("a ready plan has an id");

    // The guard itself: another plan id never starts it.
    let repo = service.scoped(ImportSource::Hubspot).repo;
    assert!(
        !repo
            .start_planned_write(&owner, ImportSource::Hubspot, Uuid::now_v7(), false)
            .await
            .unwrap(),
        "only the shown plan's id starts the write"
    );
    let refused = service
        .approve_plan(&owner, ImportSource::Hubspot, Uuid::now_v7())
        .await;
    assert!(
        matches!(refused, Err(ImportError::NotReady(text)) if text == PLAN_CHANGED),
        "{refused:?}"
    );
    // Past every earlier check (the review is current and the plan ready),
    // the review's write still does not start for another plan's id.
    let raced = service
        .scoped(ImportSource::Hubspot)
        .start_write_of(
            &owner,
            WriteApproval::Review(review),
            Some(Uuid::now_v7()),
            NotionWriteChoices::default(),
        )
        .await;
    assert!(
        matches!(raced, Err(ImportError::NotReady(text)) if text == PLAN_CHANGED),
        "{raced:?}"
    );
    assert!(
        writer.contacts.lock().unwrap().is_empty(),
        "nothing written"
    );

    let tracker = TaskTracker::new();
    let service = service
        .clone()
        .with_job_shutdown(CancellationToken::new(), tracker.clone());
    service
        .approve_plan(&owner, ImportSource::Hubspot, plan)
        .await
        .unwrap();
    tracker.close();
    tracker.wait().await;
    let done = service
        .workspace_import_report(&owner, ImportSource::Hubspot)
        .await
        .unwrap();
    assert_eq!(done.status, Some(RunStatus::Completed), "{done:?}");
    assert!(
        !writer.contacts.lock().unwrap().is_empty(),
        "written under the review"
    );
}

/// A reviewed GoHighLevel plan is approved by the person and written like
/// any CRM's.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_gohighlevel_plan_is_approved_like_any_crm(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "crm-ghl-approval", team).await;
    let mut harness = harness(&pool, Vec::new());
    let writer = Arc::new(TeamCrm::default());
    harness.service = harness.service.clone().with_crm_connections(
        vec![(ImportSource::Gohighlevel, Arc::new(Crm(Mutex::new(crm()))))],
        writer.clone(),
    );
    let service = reviewed_plan(&harness.service, &owner, ImportSource::Gohighlevel).await;
    let plan = service
        .workspace_import_report(&owner, ImportSource::Gohighlevel)
        .await
        .unwrap()
        .plan_id
        .expect("a ready plan has an id");
    let tracker = TaskTracker::new();
    let service = service
        .clone()
        .with_job_shutdown(CancellationToken::new(), tracker.clone());
    service
        .approve_plan(&owner, ImportSource::Gohighlevel, plan)
        .await
        .unwrap();
    tracker.close();
    tracker.wait().await;
    assert!(
        !writer.contacts.lock().unwrap().is_empty(),
        "written once approved"
    );
}
