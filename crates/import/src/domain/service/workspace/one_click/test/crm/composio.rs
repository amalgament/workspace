//! CRM imports end to end through the real connection and read code against
//! a fake Composio (`composio_fake`): the token connect (`pipedream_mcp`'s
//! `connect_with_token` over the real `ComposioClient` and the Postgres
//! connection store), the real readers (`import_ghl`, `import_hubspot`)
//! counted by the real `CountedProxy`, checkpoints in Postgres, and the
//! import service's plan, approval and write against the real ledger.
//!
//! Not covered here: the CRM writer. Writes go to [`TeamCrm`], the
//! recording writer the other CRM tests use, not to `ai_tools`'
//! `CrmImportWriter` over the CRM's pipeline workflows (that host crate is
//! too large to build into this crate's tests); databases (the table of
//! contacts without email) go to the one-click tests' recording
//! `Writer`. The HTTP routes and the agent tools are not driven either;
//! their service calls are.
//!
//! Expected outcomes come from the shared synthetic fixtures
//! (`composio_fake/fixtures/*.json`), whose records each name the outcome
//! the import should give them; tests read those annotations rather than
//! restating them. Known gaps are `#[ignore]`d tests asserting the desired
//! behaviour, named `known_gap_*`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use composio_fake::ghl::{self, Envelope, Fault, FaultKind, OpportunityValues, tools};
use composio_fake::{FakeComposio, HIGHLEVEL_MCP};
use import_crm::model::{ContactChannel, ContactPermission, ReadOptions};
use pipedream_mcp::domain::models::{PipedreamConnection, ProviderToken};
use pipedream_mcp::domain::ports::ConnectedAppProxy;
use pipedream_mcp::domain::service::token_connect::{
    TokenConnection, TokenConnectionError, connect_with_token,
};
use pipedream_mcp::outbound::composio::{ComposioClient, ComposioConfig};
use pipedream_mcp::outbound::pg_connection_repo::PgConnectionRepo;
use pipedream_mcp::outbound::provider::ConnectionsClient;
use serde_json::Value;

use super::*;
use crate::domain::models::calls::{Purchase, STARTS_USED};
use crate::domain::ports::{CrmRecordType, ImportPurchases};
use crate::outbound::counted_proxy::{CountedProxy, ImportMeter};
use crate::outbound::pg_crm_checkpoints::PgCrmReadCheckpoints;

mod hubspot;

/// Time between reads of one location: far under production's pace, since
/// the fake has no budget to protect.
const PACE: Duration = Duration::from_millis(10);

/// The read the fake must never be asked for: nothing but the API base.
fn assert_only_known_calls(fake: &FakeComposio) {
    assert!(
        fake.unexpected().is_empty(),
        "unexpected requests: {:?}",
        fake.unexpected()
    );
    assert!(!fake.requests().is_empty(), "the fake was used");
}

/// Organizations have not bought credits, as a new one has not.
struct NotPurchased;

impl ImportPurchases for NotPurchased {
    fn purchase<'a>(
        &'a self,
        _: &'a MacroUserIdStr<'static>,
    ) -> futures::future::BoxFuture<'a, Purchase> {
        Box::pin(async { Purchase::NotPurchased })
    }
}

/// The import service wired as the hosts wire it, over a fake Composio.
struct Live {
    fake: FakeComposio,
    client: Arc<ConnectionsClient>,
    store: Arc<PgConnectionRepo>,
    writer: Arc<TeamCrm>,
    /// Where databases are written.
    workspace: Arc<super::super::Writer>,
    service: Service,
}

impl Live {
    async fn start(pool: &PgPool) -> Self {
        Self::with(pool, ghl::GhlLocation::default()).await
    }

    async fn with(pool: &PgPool, location: ghl::GhlLocation) -> Self {
        let fake =
            FakeComposio::start(location, composio_fake::hubspot::HubSpotPortal::default()).await;
        let client = Arc::new(ConnectionsClient::Composio(
            ComposioClient::new(ComposioConfig {
                api_key: composio_fake::API_KEY.into(),
                api_url: fake.api_url(),
                callback_url: None,
            })
            .unwrap(),
        ));
        let store = Arc::new(PgConnectionRepo::new(pool.clone()));
        let meter = Arc::new(ImportMeter::new(
            Arc::new(PgImportRepo::new(pool.clone())),
            Arc::new(NotPurchased),
        ));
        let checkpoints: Arc<dyn import_crm::checkpoint::ReadCheckpoints> =
            Arc::new(PgCrmReadCheckpoints::new(pool.clone()));
        let proxy = Some(client.clone());
        // As `ai_tools::import_crm::crm_readers` registers them.
        let readers: Vec<(ImportSource, Arc<dyn CrmConnections>)> = vec![
            (
                ImportSource::Hubspot,
                Arc::new(import_hubspot::client::HubSpotConnections::new(
                    store.clone(),
                    CountedProxy::wrap(&proxy, &meter, ImportSource::Hubspot),
                )),
            ),
            (
                ImportSource::Gohighlevel,
                Arc::new(import_ghl::client::GhlConnections::new(
                    store.clone(),
                    CountedProxy::wrap(&proxy, &meter, ImportSource::Gohighlevel),
                    checkpoints.clone(),
                    import_ghl::settings::GhlSettings { interval: PACE },
                )),
            ),
        ];
        let writer = Arc::new(TeamCrm::default());
        let harness = harness(pool, Vec::new());
        let service = harness
            .service
            .with_crm_connections(readers, writer.clone())
            .with_crm_checkpoints(checkpoints);
        Self {
            fake,
            client,
            store,
            writer,
            workspace: harness.writer,
            service,
        }
    }

    /// Connect `owner`'s GoHighLevel location with a pasted token, as the
    /// connect dialog does.
    async fn connect_ghl(&self, owner: &MacroUserIdStr<'static>) -> PipedreamConnection {
        let token = ProviderToken::new("pit-fake-0001").unwrap();
        connect_with_token(
            self.store.as_ref(),
            self.client.as_ref(),
            owner,
            TokenConnection {
                app_slug: HIGHLEVEL_MCP,
                token: &token,
                provider_account: Some(ghl::LOCATION_ID),
                server_name: Some("GoHighLevel"),
            },
        )
        .await
        .expect("token connect")
    }

    /// Plan `source` for `owner` with `options`, approve it as the person
    /// on the approval page, and wait for the write.
    async fn reviewed(
        &self,
        owner: &MacroUserIdStr<'static>,
        source: ImportSource,
        options: ReadOptions,
    ) -> NotionImportReport {
        let service = reviewed_plan_with(&self.service, owner, source, options).await;
        let ready = service
            .workspace_import_report(owner, source)
            .await
            .unwrap();
        assert_eq!(ready.status, Some(RunStatus::Ready), "{ready:?}");
        assert!(
            self.writer.contacts.lock().unwrap().is_empty(),
            "nothing written before approval"
        );
        self.approve(
            owner,
            source,
            ready.plan_id.expect("a ready plan has an id"),
        )
        .await
    }

    async fn approve(
        &self,
        owner: &MacroUserIdStr<'static>,
        source: ImportSource,
        plan: Uuid,
    ) -> NotionImportReport {
        let tracker = TaskTracker::new();
        let service = self
            .service
            .clone()
            .with_job_shutdown(CancellationToken::new(), tracker.clone());
        service.approve_plan(owner, source, plan).await.unwrap();
        tracker.close();
        tracker.wait().await;
        service
            .workspace_import_report(owner, source)
            .await
            .unwrap()
    }

    /// Everything the preview offers, notes and tasks included.
    async fn everything(
        &self,
        owner: &MacroUserIdStr<'static>,
        source: ImportSource,
    ) -> ReadOptions {
        let preview = WorkspaceImporter::preview_crm(&self.service, owner, source)
            .await
            .unwrap()
            .expect("a preview");
        ReadOptions {
            custom_fields: preview
                .custom_fields
                .into_iter()
                .map(|field| field.key)
                .collect(),
            notes_and_tasks: preview.notes_and_tasks,
        }
    }

    async fn one_click(
        &self,
        owner: &MacroUserIdStr<'static>,
        source: ImportSource,
    ) -> NotionImportReport {
        let tracker = TaskTracker::new();
        let service = self
            .service
            .clone()
            .with_job_shutdown(CancellationToken::new(), tracker.clone());
        service
            .import_everything(owner, source, None)
            .await
            .unwrap();
        tracker.close();
        tracker.wait().await;
        service
            .workspace_import_report(owner, source)
            .await
            .unwrap()
    }

    /// The pipeline or list `name` the import created.
    fn pipeline(&self, name: &str) -> Uuid {
        self.writer
            .pipelines
            .lock()
            .unwrap()
            .iter()
            .find(|(_, pipeline)| pipeline.name == name)
            .map(|(id, _)| *id)
            .unwrap_or_else(|| panic!("no pipeline {name}"))
    }

    fn pipeline_names(&self) -> BTreeSet<String> {
        self.writer
            .pipelines
            .lock()
            .unwrap()
            .iter()
            .map(|(_, pipeline)| pipeline.name.clone())
            .collect()
    }

    /// Each contact's properties, by its email: what the import set on it.
    fn contact_properties(&self) -> Vec<(String, Vec<(String, String)>)> {
        let by_id: HashMap<Uuid, String> = self
            .writer
            .contacts
            .lock()
            .unwrap()
            .iter()
            .map(|(email, id)| (*id, email.clone()))
            .collect();
        let mut by_email: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for (contact, values) in self.writer.properties.lock().unwrap().iter() {
            let email = by_id.get(contact).cloned().unwrap_or_default();
            by_email.entry(email).or_default().extend(values.iter().cloned());
        }
        by_email.into_iter().collect()
    }

    /// Entries on `pipeline`, each with its record's email.
    fn entries(&self, pipeline: Uuid) -> Vec<(String, Vec<(String, String)>)> {
        let by_id: HashMap<Uuid, String> = self
            .writer
            .contacts
            .lock()
            .unwrap()
            .iter()
            .map(|(email, id)| (*id, email.clone()))
            .collect();
        self.writer
            .entries
            .lock()
            .unwrap()
            .iter()
            .filter(|(on, _, _)| *on == pipeline)
            .map(|(_, record, values)| {
                let email = match record {
                    CrmEntryRecord::Id(id) => by_id.get(id).cloned().unwrap_or_default(),
                    CrmEntryRecord::Email(email) => email.clone(),
                };
                (email, values.clone())
            })
            .collect()
    }
}

/// `label`'s value in an entry: its own field, or its `Label: value` line in
/// Details.
fn value_of(values: &[(String, String)], label: &str) -> Option<String> {
    values
        .iter()
        .find(|(name, _)| name == label)
        .map(|(_, value)| value.clone())
        .or_else(|| {
            let details = values.iter().find(|(name, _)| name == "Details")?;
            details
                .1
                .lines()
                .find_map(|line| line.strip_prefix(&format!("{label}: ")))
                .map(str::to_owned)
        })
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn records<'a>(fixture: &'a Value, list: &str) -> impl Iterator<Item = &'a Value> {
    fixture[list].as_array().into_iter().flatten()
}

fn count(fixture: &Value, key: &str) -> u32 {
    u32::try_from(
        fixture["expected_counts"][key]
            .as_u64()
            .unwrap_or_else(|| panic!("expected_counts.{key}")),
    )
    .unwrap()
}

/// The fixture's contacts expected to land, by lowercased email, first
/// record per email (later duplicates are merged into it).
fn landed_contacts(fixture: &Value) -> BTreeMap<String, &Value> {
    let mut landed = BTreeMap::new();
    for contact in records(fixture, "contacts") {
        if contact["expected"]["outcome"] == "imported" {
            landed
                .entry(text(contact, "email").to_ascii_lowercase())
                .or_insert(contact);
        }
    }
    landed
}

/// Report failures by title, with their reasons.
fn failures(report: &NotionImportReport) -> BTreeMap<String, String> {
    report
        .failures
        .iter()
        .map(|failure| {
            (
                failure.title.clone(),
                failure.reason.clone().unwrap_or_default(),
            )
        })
        .collect()
}

/// A token connect for `highlevel_mcp` must name the location: without it,
/// Composio's connection fields cannot be filled, so nothing is sent; with
/// it, the account holds the location and the import keys rows by it.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_highlevel_token_connect_needs_the_location(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "ghl-connect", team).await;
    let live = Live::start(&pool).await;
    let token = ProviderToken::new("pit-fake-0001").unwrap();
    let refused = connect_with_token(
        live.store.as_ref(),
        live.client.as_ref(),
        &owner,
        TokenConnection {
            app_slug: HIGHLEVEL_MCP,
            token: &token,
            provider_account: None,
            server_name: None,
        },
    )
    .await;
    assert!(
        matches!(
            &refused,
            Err(TokenConnectionError::Token(pipedream_mcp::domain::ports::TokenConnectError::MissingFields(fields)))
                if fields == &vec!["Location ID".to_owned()]
        ),
        "{refused:?}"
    );
    assert!(
        live.fake.accounts().is_empty(),
        "no account was created without the location"
    );

    let connection = live.connect_ghl(&owner).await;
    let accounts = live.fake.accounts();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id, connection.account_id);
    assert_eq!(
        accounts[0].fields,
        vec![("location_id".to_owned(), ghl::LOCATION_ID.to_owned())],
        "Composio holds the location (and never the fake the token)"
    );
    assert_only_known_calls(&live.fake);
}

/// The whole GoHighLevel location, chosen field by field from the preview,
/// planned, approved and written: every outcome the fixture names.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_reviewed_gohighlevel_import_lands_every_record_as_the_fixture_says(pool: PgPool) {
    let fixture = ghl::fixture();
    let team = Uuid::now_v7();
    let owner = member(&pool, "ghl-reviewed", team).await;
    let live = Live::start(&pool).await;
    live.connect_ghl(&owner).await;

    let options = live.everything(&owner, ImportSource::Gohighlevel).await;
    assert!(options.notes_and_tasks);
    assert_eq!(
        options.custom_fields.len(),
        records(&fixture["custom_fields"], "contact").count()
            + records(&fixture["custom_fields"], "opportunity").count(),
        "every contact and opportunity field is offered"
    );
    let report = live
        .reviewed(&owner, ImportSource::Gohighlevel, options)
        .await;

    assert_eq!(report.status, Some(RunStatus::Completed), "{report:?}");
    assert_eq!(report.contacts, count(&fixture, "plan_contacts"));
    assert_eq!(report.deals, count(&fixture, "plan_deals"));
    assert_eq!(report.companies, count(&fixture, "plan_companies"));
    // The fixture's pipelines and lists, less the contact list (contact
    // fields are properties now), and the table of contacts without email.
    assert_eq!(
        report.pipelines,
        count(&fixture, "plan_pipelines"),
        "{:?}",
        live.pipeline_names()
    );
    for warning in [
        import_ghl_warning("users"),
        import_ghl_warning("businesses"),
    ] {
        assert!(
            report.warnings.iter().any(|found| found.contains(&warning)),
            "GoHighLevel {warning} are not read and the plan says so: {:?}",
            report.warnings
        );
    }

    // Contacts without an email are rows of their table, not failures;
    // deals whose only contact is one of them fail, pointing at the table.
    let failed = failures(&report);
    let no_email: Vec<&Value> = records(&fixture, "contacts")
        .filter(|contact| contact["expected"]["outcome"] == "skipped-no-email")
        .collect();
    assert_eq!(
        no_email.len() as u32,
        count(&fixture, "contacts_failed_no_email")
    );
    for contact in &no_email {
        assert!(
            !failed.contains_key(&text(contact, "name")),
            "{}: {failed:?}",
            contact["key"]
        );
    }
    let table = "GoHighLevel contacts without email";
    assert_eq!(
        *live.workspace.databases.lock().unwrap(),
        vec![table.to_owned()]
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains(table)),
        "{:?}",
        report.warnings
    );
    let rows = live.workspace.row_texts.lock().unwrap().clone();
    assert_eq!(rows.len(), no_email.len());
    for contact in &no_email {
        let row = rows
            .iter()
            .find(|row| row.first() == Some(&text(contact, "name")))
            .unwrap_or_else(|| panic!("{} has a row", contact["key"]));
        assert!(row.contains(&text(contact, "phone")), "{row:?}");
        assert!(
            row.iter().any(|cell| cell.starts_with("con_")),
            "its source id: {row:?}"
        );
    }
    let mut refused = 0;
    for opp in records(&fixture, "opportunities") {
        if opp["expected"]["outcome"] == "refused" {
            refused += 1;
            let reason = failed.get(&text(opp, "name")).cloned().unwrap_or_default();
            assert!(
                reason.contains("no email address") && reason.contains(table),
                "{}: {reason}",
                opp["key"]
            );
            assert!(
                rows.iter()
                    .any(|row| row.iter().any(|cell| cell.contains(&text(opp, "name")))),
                "{} is listed on its contact's row",
                opp["key"]
            );
        }
    }
    assert_eq!(refused, count(&fixture, "deals_refused"));

    // One Macro contact per distinct email, each on the contacts list once.
    assert_eq!(
        live.writer.contacts.lock().unwrap().len() as u32,
        count(&fixture, "macro_contacts_distinct_emails")
    );
    let list = live.contact_properties();
    // Contact fields are properties now: a contact with nothing of its own
    // to keep has none, so fewer contacts hold them than had list entries.
    assert!(list.len() as u32 <= count(&fixture, "contacts_list_entries"));
    let companies: BTreeSet<String> = live
        .writer
        .companies
        .lock()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let expected_companies: BTreeSet<String> =
        records(&fixture["expected_counts"], "macro_companies_by_domain")
            .filter_map(|domain| domain.as_str().map(str::to_owned))
            .collect();
    assert_eq!(companies, expected_companies);

    // Each landed contact's entry: do-not-contact, tags, chosen custom
    // fields and tasks, as the fixture expects them.
    // A contact a duplicate was merged into holds its own values among the
    // duplicate's.
    let entries: HashMap<String, Vec<(String, String)>> = list.into_iter().collect();
    for (email, contact) in landed_contacts(&fixture) {
        let key = &contact["key"];
        let merged = records(&fixture, "contacts").any(|other| other["duplicate_of"] == *key);
        let values = entries
            .get(&email)
            .unwrap_or_else(|| panic!("{key} has an entry"));
        let expected = &contact["expected"];
        assert_eq!(
            value_of(values, "Do not contact").as_deref(),
            expected["do_not_contact"]["current"].as_str(),
            "{key}"
        );
        if let Some(channels) = expected["do_not_contact"]["channels"].as_str() {
            assert_eq!(
                value_of(values, "Do not contact channels").as_deref(),
                Some(channels),
                "{key}"
            );
        }
        let tags: BTreeSet<String> = value_of(values, "Tags")
            .unwrap_or_default()
            .split(", ")
            .map(str::to_owned)
            .collect();
        let expected_tags: BTreeSet<String> = records(expected, "tags_set")
            .filter_map(|tag| tag.as_str().map(str::to_owned))
            .collect();
        if merged {
            assert!(tags.is_superset(&expected_tags), "{key}: {tags:?}");
        } else {
            assert_eq!(tags, expected_tags, "{key}");
        }
        let uncertain: Vec<&str> = records(expected, "format_uncertain")
            .filter_map(Value::as_str)
            .collect();
        for (label, value) in expected["properties_when_all_chosen"]
            .as_object()
            .into_iter()
            .flatten()
        {
            let found = value_of(values, label);
            if uncertain.contains(&label.as_str()) {
                assert!(found.is_some(), "{key}: {label} copied in some form");
            } else if merged {
                let found = found.unwrap_or_default();
                assert!(
                    found.contains(value.as_str().unwrap_or_default()),
                    "{key}: {label} in {found}"
                );
            } else {
                assert_eq!(
                    found.as_deref(),
                    value.as_str(),
                    "{key}: {label} in {values:?}"
                );
            }
        }
    }

    // Do-not-contact is recorded for every contact before it is written,
    // the phone-only ones too.
    let recorded = live.writer.do_not_contact.lock().unwrap().clone();
    let blocked = recorded
        .iter()
        .filter(|(_, dnd, _)| {
            dnd.channels
                .iter()
                .any(|(_, state)| *state == ContactPermission::Blocked)
        })
        .count() as u32;
    let allowed = recorded
        .iter()
        .filter(|(_, dnd, _)| {
            [
                ContactChannel::Email,
                ContactChannel::Sms,
                ContactChannel::Call,
                ContactChannel::Whatsapp,
            ]
            .into_iter()
            .all(|channel| dnd.on(channel) == ContactPermission::Allowed)
        })
        .count() as u32;
    assert_eq!(
        recorded.len(),
        records(&fixture, "contacts").count(),
        "one record per contact"
    );
    assert_eq!(blocked, count(&fixture, "dnd_yes"));
    assert_eq!(allowed, count(&fixture, "dnd_no"));
    assert_eq!(
        recorded.len() as u32 - blocked - allowed,
        count(&fixture, "dnd_unknown")
    );
    let phone_only_opted_out = records(&fixture, "contacts")
        .find(|contact| contact["email"].is_null() && contact["dnd"]["sms"] == true)
        .expect("the fixture has a phone-only opt-out");
    assert!(
        recorded.iter().any(|(_, dnd, _)| {
            dnd.phones.contains(&text(phone_only_opted_out, "phone"))
                && dnd.on(ContactChannel::Sms) == ContactPermission::Blocked
        }),
        "a refused phone-only contact still has its opt-out held"
    );

    // Deals, by pipeline and stage, with their revenue. HighLevel's deals
    // are per person: their pipelines track contacts, and each deal is its
    // contact's own entry, never a stand-in company's.
    let contact_ids: BTreeSet<Uuid> = live
        .writer
        .contacts
        .lock()
        .unwrap()
        .values()
        .copied()
        .collect();
    for (pipeline, expected) in fixture["expected_counts"]["deals_by_pipeline"]
        .as_object()
        .unwrap()
    {
        let id = live.pipeline(pipeline);
        let record_type = live
            .writer
            .pipelines
            .lock()
            .unwrap()
            .iter()
            .find(|(found, _)| *found == id)
            .map(|(_, pipeline)| pipeline.record_type);
        assert_eq!(record_type, Some(CrmRecordType::Contact), "{pipeline}");
        for (on, record, _) in live.writer.entries.lock().unwrap().iter() {
            if *on == id {
                assert!(
                    matches!(record, CrmEntryRecord::Id(contact) if contact_ids.contains(contact)),
                    "{pipeline}: {record:?}"
                );
            }
        }
        let deals = live.entries(id);
        assert_eq!(
            deals.len() as u64,
            expected["deals"].as_u64().unwrap(),
            "{pipeline}"
        );
        let mut stages: BTreeMap<String, u64> = BTreeMap::new();
        for (_, values) in &deals {
            *stages
                .entry(value_of(values, "Stage").unwrap_or_default())
                .or_default() += 1;
        }
        let expected_stages: BTreeMap<String, u64> = expected["per_stage"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(stage, n)| (stage.clone(), n.as_u64().unwrap()))
            .collect();
        assert_eq!(stages, expected_stages, "{pipeline}");
    }
    for opp in
        records(&fixture, "opportunities").filter(|opp| opp["expected"]["outcome"] == "imported")
    {
        let expected = &opp["expected"];
        let deals = live.entries(live.pipeline(&text(expected, "pipeline")));
        let (email, values) = deals
            .iter()
            .find(|(_, values)| value_of(values, "Deal").as_deref() == opp["name"].as_str())
            .unwrap_or_else(|| panic!("{} written", opp["key"]));
        assert_eq!(
            email,
            &text(expected, "record_email").to_ascii_lowercase(),
            "{}",
            opp["key"]
        );
        assert_eq!(
            value_of(values, "Stage"),
            Some(text(expected, "stage")),
            "{}",
            opp["key"]
        );
        assert_eq!(
            value_of(values, "Revenue"),
            Some(text(expected, "revenue")),
            "{}",
            opp["key"]
        );
    }

    // Tasks the fixture expects to show, as text on their contact.
    for task in
        records(&fixture, "tasks").filter(|task| task["expected"]["outcome"] == "imported-as-text")
    {
        let contact = records(&fixture, "contacts")
            .find(|c| c["key"] == task["contact"])
            .unwrap();
        let values = &entries[&text(contact, "email").to_ascii_lowercase()];
        let tasks = value_of(values, "Tasks").unwrap_or_default();
        assert!(
            tasks.contains(&text(&task["expected"], "line")),
            "{}: {tasks}",
            task["key"]
        );
    }

    // Only tools ran, only known ones, and never the proxy.
    assert_only_known_calls(&live.fake);
    assert!(
        live.fake
            .requests()
            .iter()
            .all(|logged| logged.proxied().is_none())
    );
}

/// GoHighLevel's warnings for reads its toolkit has no tool for.
fn import_ghl_warning(what: &str) -> String {
    format!("GoHighLevel {what} were not read")
}

/// The opportunity custom field values the fixture wants on each deal,
/// and what each deal entry holds.
async fn opportunity_fields(
    pool: &PgPool,
    shape: OpportunityValues,
) -> Vec<(String, String, Option<String>)> {
    let fixture = ghl::fixture();
    let team = Uuid::now_v7();
    let owner = member(pool, "ghl-opp-fields", team).await;
    let live = Live::with(
        pool,
        ghl::GhlLocation::default().with_opportunity_values(shape),
    )
    .await;
    live.connect_ghl(&owner).await;
    let options = live.everything(&owner, ImportSource::Gohighlevel).await;
    let report = live
        .reviewed(&owner, ImportSource::Gohighlevel, options)
        .await;
    assert_eq!(report.status, Some(RunStatus::Completed), "{report:?}");
    let mut found = Vec::new();
    for opp in
        records(&fixture, "opportunities").filter(|opp| opp["expected"]["outcome"] == "imported")
    {
        let deals = live.entries(live.pipeline(&text(&opp["expected"], "pipeline")));
        let values = deals
            .iter()
            .find(|(_, values)| value_of(values, "Deal").as_deref() == opp["name"].as_str())
            .map(|(_, values)| values.clone())
            .unwrap_or_default();
        for (label, value) in opp["expected"]["custom_desired"]
            .as_object()
            .into_iter()
            .flatten()
        {
            found.push((
                format!("{} {label}", opp["key"]),
                value.as_str().unwrap_or_default().to_owned(),
                value_of(&values, label),
            ));
        }
    }
    assert!(!found.is_empty());
    found
}

/// Opportunity custom fields in the shape HighLevel's spec documents
/// (`fieldValue`) reach the deal.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn opportunity_custom_fields_in_the_documented_shape_are_copied(pool: PgPool) {
    for (what, want, got) in opportunity_fields(&pool, OpportunityValues::FieldValue).await {
        assert_eq!(got.as_deref(), Some(want.as_str()), "{what}");
    }
}

/// Opportunity custom fields in typed value keys (`fieldValueString`,
/// `fieldValueNumber`, `fieldValueArray`) reach the deal too.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn opportunity_custom_fields_in_typed_keys_are_copied(pool: PgPool) {
    for (what, want, got) in opportunity_fields(&pool, OpportunityValues::Typed).await {
        assert_eq!(got.as_deref(), Some(want.as_str()), "{what}");
    }
}

/// Every envelope a tool answer may come in reads the same location.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn every_tool_envelope_reads_the_same_location(pool: PgPool) {
    let fixture = ghl::fixture();
    for (n, envelope) in Envelope::ALL.into_iter().enumerate() {
        // A person and team per shape: each run uses a daily start, and a
        // teammate's import would link the first one's copies instead.
        let team = Uuid::now_v7();
        let owner = member(&pool, &format!("ghl-envelope-{n}"), team).await;
        let live = Live::with(&pool, ghl::GhlLocation::default().with_envelope(envelope)).await;
        live.connect_ghl(&owner).await;
        let report = live.one_click(&owner, ImportSource::Gohighlevel).await;
        assert_eq!(
            report.status,
            Some(RunStatus::Completed),
            "{envelope:?}: {report:?}"
        );
        assert_eq!(
            report.contacts,
            count(&fixture, "plan_contacts"),
            "{envelope:?}"
        );
        assert_eq!(report.deals, count(&fixture, "plan_deals"), "{envelope:?}");
        assert!(
            live.contact_properties().len() as u32 <= count(&fixture, "contacts_list_entries"),
            "{envelope:?}"
        );
    }
}

/// One click copies the least: no custom fields and no tasks, which are
/// never asked for.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_one_click_gohighlevel_import_copies_records_without_choices(pool: PgPool) {
    let fixture = ghl::fixture();
    let team = Uuid::now_v7();
    let owner = member(&pool, "ghl-one-click", team).await;
    let live = Live::start(&pool).await;
    live.connect_ghl(&owner).await;
    let report = live.one_click(&owner, ImportSource::Gohighlevel).await;
    assert_eq!(report.status, Some(RunStatus::Completed), "{report:?}");
    assert!(report.one_click);
    assert_eq!(report.contacts, count(&fixture, "plan_contacts"));
    assert_eq!(report.deals, count(&fixture, "plan_deals"));
    assert!(live.contact_properties().len() as u32 <= count(&fixture, "contacts_list_entries"));
    let custom: Vec<String> = records(&fixture["custom_fields"], "contact")
        .chain(records(&fixture["custom_fields"], "opportunity"))
        .map(|field| text(field, "name"))
        .collect();
    for (_, _, values) in live.writer.entries.lock().unwrap().iter() {
        for label in &custom {
            assert!(
                value_of(values, label).is_none(),
                "{label} copied without being chosen"
            );
        }
        assert!(value_of(values, "Tasks").is_none());
    }
    assert!(
        live.fake
            .tool_calls()
            .iter()
            .all(|(tool, _)| tool != tools::TASKS),
        "tasks are never asked for"
    );
    assert_only_known_calls(&live.fake);
}

/// The first 429 stops the read with the pages read so far kept; the next
/// start resumes after them instead of reading them again.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_rate_limit_stops_the_read_and_the_next_start_resumes(pool: PgPool) {
    for (n, kind) in [FaultKind::RateLimitedTool, FaultKind::RateLimitedInEnvelope]
        .into_iter()
        .enumerate()
    {
        let team = Uuid::now_v7();
        let owner = member(&pool, &format!("ghl-429-{n}"), team).await;
        let live = Live::with(
            &pool,
            ghl::GhlLocation::default().with_fault(Fault {
                tool: tools::CONTACTS,
                page: 1,
                kind: kind.clone(),
                times: 1,
            }),
        )
        .await;
        live.connect_ghl(&owner).await;
        let service = reviewed_plan_with(
            &live.service,
            &owner,
            ImportSource::Gohighlevel,
            ReadOptions::default(),
        )
        .await;
        let stopped = service
            .workspace_import_report(&owner, ImportSource::Gohighlevel)
            .await
            .unwrap();
        assert_eq!(
            stopped.status,
            Some(RunStatus::Failed),
            "{kind:?}: {stopped:?}"
        );
        let error = stopped.error.clone().unwrap_or_default();
        assert!(error.contains("rate limit"), "{kind:?}: {error}");
        let contact_pages = |calls: &[(String, Value)]| -> Vec<Option<String>> {
            calls
                .iter()
                .filter(|(tool, _)| tool == tools::CONTACTS)
                .map(|(_, arguments)| arguments["query_startAfterId"].as_str().map(str::to_owned))
                .collect()
        };
        assert_eq!(
            contact_pages(&live.fake.tool_calls()),
            vec![None, Some("con_c20".to_owned())],
            "{kind:?}: no retry after the 429"
        );

        live.fake.clear_requests();
        let report = live
            .reviewed(&owner, ImportSource::Gohighlevel, ReadOptions::default())
            .await;
        assert_eq!(
            report.status,
            Some(RunStatus::Completed),
            "{kind:?}: {report:?}"
        );
        let pages = contact_pages(&live.fake.tool_calls());
        assert_eq!(
            pages.first(),
            Some(&Some("con_c20".to_owned())),
            "{kind:?}: resumes after the kept page, not from the start: {pages:?}"
        );
        assert_eq!(
            report.contacts,
            count(&ghl::fixture(), "plan_contacts"),
            "{kind:?}"
        );
    }
}

/// Three runs start per person, app and day, and a run that failed still
/// used its start.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn three_starts_a_day_and_a_failed_start_counts(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "ghl-starts", team).await;
    let live = Live::with(
        &pool,
        ghl::GhlLocation::default().with_fault(Fault {
            tool: tools::CUSTOM_FIELDS,
            page: 0,
            kind: FaultKind::ToolError("HighLevel API error 500: internal".into()),
            times: 1,
        }),
    )
    .await;
    live.connect_ghl(&owner).await;
    let first = live.one_click(&owner, ImportSource::Gohighlevel).await;
    assert_eq!(first.status, Some(RunStatus::Failed), "{first:?}");
    for _ in 0..2 {
        let report = live.one_click(&owner, ImportSource::Gohighlevel).await;
        assert_eq!(report.status, Some(RunStatus::Completed), "{report:?}");
    }
    let fourth = live
        .service
        .import_everything(&owner, ImportSource::Gohighlevel, None)
        .await;
    assert!(
        matches!(&fourth, Err(ImportError::NotReady(text)) if *text == STARTS_USED),
        "{fourth:?}"
    );
}

/// Current behaviour, named: every reviewed plan uses a daily start, so a
/// person who re-plans to change what is copied (three times) cannot plan
/// again that day, even though nothing was written.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn each_reviewed_plan_uses_a_daily_start(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "ghl-replans", team).await;
    let live = Live::start(&pool).await;
    live.connect_ghl(&owner).await;
    for _ in 0..3 {
        reviewed_plan_with(
            &live.service,
            &owner,
            ImportSource::Gohighlevel,
            ReadOptions::default(),
        )
        .await;
    }
    assert!(
        live.writer.contacts.lock().unwrap().is_empty(),
        "nothing written"
    );
    let fourth = live
        .service
        .prepare_crm_import(
            &owner,
            ImportSource::Gohighlevel,
            Some(NotionSharing::Team),
            ReadOptions::default(),
            Duration::ZERO,
        )
        .await;
    assert!(
        matches!(&fourth, Err(ImportError::NotReady(text)) if *text == STARTS_USED),
        "{fourth:?}"
    );
}

/// Composio refuses a proxy endpoint off the toolkit's domain; the error
/// carries Composio's own message, not "account not usable", so a person
/// is not told to reconnect a working account.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_proxy_origin_mismatch_names_composios_reason(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "ghl-origin", team).await;
    let live = Live::start(&pool).await;
    let connection = live.connect_ghl(&owner).await;
    let refused = live
        .client
        .proxy(
            &connection,
            http::Method::GET,
            &format!(
                "https://services.leadconnectorhq.com/contacts/?locationId={}",
                ghl::LOCATION_ID
            ),
            &http::HeaderMap::new(),
            None,
            None,
        )
        .await
        .expect_err("refused");
    let error = format!("{refused:#}");
    assert!(
        error.contains(composio_fake::ORIGIN_MISMATCH_SLUG),
        "{error}"
    );
    assert!(
        error.contains("www.gohighlevel.com"),
        "Composio's message: {error}"
    );
    assert!(!error.contains("not usable"), "{error}");
}

/// A duplicate contact (same email as an earlier one) is merged into the
/// earlier one's entry, keeping every value and task, and the plan says so.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_duplicate_contact_keeps_its_values(pool: PgPool) {
    let fixture = ghl::fixture();
    let team = Uuid::now_v7();
    let owner = member(&pool, "ghl-duplicates", team).await;
    let live = Live::start(&pool).await;
    live.connect_ghl(&owner).await;
    let options = live.everything(&owner, ImportSource::Gohighlevel).await;
    let report = live
        .reviewed(&owner, ImportSource::Gohighlevel, options)
        .await;
    for duplicate in records(&fixture, "contacts").filter(|c| !c["duplicate_of"].is_null()) {
        let email = text(duplicate, "email").to_ascii_lowercase();
        assert!(
            report.warnings.iter().any(|warning| {
                warning.contains(&email) && warning.contains(&text(duplicate, "name"))
            }),
            "the merge of {} is in the plan: {:?}",
            duplicate["key"],
            report.warnings
        );
    }
    let entries: HashMap<String, Vec<(String, String)>> = live
        .contact_properties()
        .into_iter()
        .collect();
    for duplicate in records(&fixture, "contacts").filter(|c| !c["duplicate_of"].is_null()) {
        let values = &entries[&text(duplicate, "email").to_ascii_lowercase()];
        for (label, value) in duplicate["expected"]["properties_when_all_chosen"]
            .as_object()
            .into_iter()
            .flatten()
        {
            let found = value_of(values, label).unwrap_or_default();
            assert!(
                found.contains(value.as_str().unwrap_or_default()),
                "{}: {label}",
                duplicate["key"]
            );
        }
    }
}

/// Phone-only contacts are not refused: they are rows of the table of
/// contacts without email (one click too).
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn phone_only_contacts_land_in_their_table(pool: PgPool) {
    let fixture = ghl::fixture();
    let team = Uuid::now_v7();
    let owner = member(&pool, "ghl-phone-only-table", team).await;
    let live = Live::start(&pool).await;
    live.connect_ghl(&owner).await;
    let report = live.one_click(&owner, ImportSource::Gohighlevel).await;
    assert_eq!(report.status, Some(RunStatus::Completed), "{report:?}");
    let failed = failures(&report);
    for contact in records(&fixture, "contacts").filter(|c| c["email"].is_null()) {
        assert!(!failed.contains_key(&text(contact, "name")), "{failed:?}");
    }
    assert_eq!(
        live.workspace.row_texts.lock().unwrap().len() as u32,
        count(&fixture, "contacts_failed_no_email")
    );
}

/// Known gap: deals whose only contact is phone-only are refused (listed
/// on the contact's row in the table of contacts without email): CRM
/// contacts are kept by email, so there is no contact for them to track.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
#[ignore = "known gap: deals of phone-only contacts are not pipeline entries (contacts are kept by email)"]
async fn known_gap_phone_only_contacts_and_their_deals_import(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "ghl-phone-only", team).await;
    let live = Live::start(&pool).await;
    live.connect_ghl(&owner).await;
    let report = live.one_click(&owner, ImportSource::Gohighlevel).await;
    assert!(report.failures.is_empty(), "{:?}", report.failures);
}

/// Known gap: everyone not opted out reads "Do not contact: Unknown" unless
/// HighLevel states all four channels inactive; the desired reading for a
/// contact HighLevel shows as not opted out is No.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
#[ignore = "known gap: do not contact is Unknown for everyone not opted out"]
async fn known_gap_contacts_not_opted_out_read_no(pool: PgPool) {
    let fixture = ghl::fixture();
    let team = Uuid::now_v7();
    let owner = member(&pool, "ghl-dnd-no", team).await;
    let live = Live::start(&pool).await;
    live.connect_ghl(&owner).await;
    live.one_click(&owner, ImportSource::Gohighlevel).await;
    let entries: HashMap<String, Vec<(String, String)>> = live
        .contact_properties()
        .into_iter()
        .collect();
    for (email, contact) in landed_contacts(&fixture) {
        assert_eq!(
            value_of(&entries[&email], "Do not contact").as_deref(),
            contact["expected"]["do_not_contact"]["desired"].as_str(),
            "{}",
            contact["key"]
        );
    }
}
