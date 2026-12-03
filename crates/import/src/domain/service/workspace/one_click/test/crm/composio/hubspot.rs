//! HubSpot end to end: an OAuth link connect, then the reader's proxied
//! CRM v3 reads against the fake portal.

use composio_fake::HUBSPOT;
use composio_fake::hubspot::fixture;
use pipedream_mcp::domain::models::ConnectStart;
use pipedream_mcp::domain::ports::PipedreamConnect;
use pipedream_mcp::domain::service::complete_pipedream_connection;

use super::*;

impl Live {
    /// Connect `owner`'s HubSpot portal through Composio's link flow, the
    /// person finishing the sign-in at Composio.
    async fn connect_hubspot(&self, owner: &MacroUserIdStr<'static>) {
        let started = self
            .client
            .start_connection(&self.client.external_user_id(owner), Some(HUBSPOT))
            .await
            .expect("link");
        let ConnectStart::Redirect { account_id, .. } = started else {
            panic!("Composio connects by redirect")
        };
        self.fake.authorize(&account_id);
        complete_pipedream_connection(
            self.store.as_ref(),
            self.store.as_ref(),
            self.client.as_ref(),
            owner,
            &account_id,
            Some("HubSpot"),
        )
        .await
        .expect("complete");
    }
}

/// The HubSpot portal planned with every field chosen, approved and
/// written: every outcome the fixture names.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_reviewed_hubspot_import_lands_every_record_as_the_fixture_says(pool: PgPool) {
    let fixture = fixture();
    let team = Uuid::now_v7();
    let owner = member(&pool, "hubspot-reviewed", team).await;
    let live = Live::start(&pool).await;
    live.connect_hubspot(&owner).await;
    // HubSpot offers no preview (its reader answers `None`), so nothing is
    // chosen field by field; choose everything the fixture has.
    assert!(
        WorkspaceImporter::preview_crm(&live.service, &owner, ImportSource::Hubspot)
            .await
            .unwrap()
            .is_none()
    );
    let options = ReadOptions {
        custom_fields: records(&fixture["custom_fields"], "contact")
            .chain(records(&fixture["custom_fields"], "deal"))
            .map(|field| text(field, "key"))
            .collect(),
        notes_and_tasks: true,
    };
    let report = live.reviewed(&owner, ImportSource::Hubspot, options).await;

    assert_eq!(report.status, Some(RunStatus::Completed), "{report:?}");
    assert_eq!(report.contacts, count(&fixture, "plan_contacts"));
    assert_eq!(report.deals, count(&fixture, "plan_deals"));
    assert_eq!(report.companies, count(&fixture, "plan_companies"));
    let names = live.pipeline_names();
    assert!(!names.contains("HubSpot contacts"), "{names:?}");
    for name in [
        "FX Purchase Pipeline",
        "FX Refi Pipeline",
    ] {
        assert!(names.contains(name), "{names:?}");
    }

    // Contacts without an email are rows of their table, not failures;
    // deals whose only contact is one of them fail, naming the table.
    let failed = failures(&report);
    let table = "HubSpot contacts without email";
    let no_email = records(&fixture, "contacts")
        .filter(|c| c["expected"]["outcome"] == "skipped-no-email")
        .count();
    for contact in
        records(&fixture, "contacts").filter(|c| c["expected"]["outcome"] == "skipped-no-email")
    {
        assert!(
            !failed.contains_key(&text(contact, "name")),
            "{}: {failed:?}",
            contact["key"]
        );
    }
    assert_eq!(live.workspace.row_texts.lock().unwrap().len(), no_email);
    assert_eq!(
        *live.workspace.databases.lock().unwrap(),
        vec![table.to_owned()]
    );
    for deal in records(&fixture, "opportunities").filter(|d| d["expected"]["outcome"] == "refused")
    {
        let reason = failed.get(&text(deal, "name")).cloned().unwrap_or_default();
        assert!(
            reason.contains("no email address") && reason.contains(table),
            "{}: {reason}",
            deal["key"]
        );
    }
    assert_eq!(
        live.writer.contacts.lock().unwrap().len() as u32,
        count(&fixture, "macro_contacts_distinct_emails")
    );
    let list = live.contact_properties();
    assert!(list.len() as u32 <= count(&fixture, "contacts_list_entries"));
    let entries: HashMap<String, Vec<(String, String)>> = list.into_iter().collect();
    for (email, contact) in landed_contacts(&fixture) {
        let values = &entries[&email];
        for (label, value) in contact["expected"]["properties"]
            .as_object()
            .into_iter()
            .flatten()
        {
            assert_eq!(
                value_of(values, label).as_deref(),
                value.as_str(),
                "{}: {label}",
                contact["key"]
            );
        }
        // Current behaviour, by design at this commit: the HubSpot reader
        // reads no do-not-contact state, phone, notes or tasks.
        for label in ["Do not contact", "Phone", "Notes", "Tasks"] {
            assert!(
                value_of(values, label).is_none(),
                "{}: {label}",
                contact["key"]
            );
        }
    }
    assert!(
        live.writer.do_not_contact.lock().unwrap().is_empty(),
        "known gap: the HubSpot reader records no do-not-contact state"
    );

    for (pipeline, expected) in fixture["expected_counts"]["deals_by_pipeline"]
        .as_object()
        .unwrap()
    {
        let deals = live.entries(live.pipeline(pipeline));
        assert_eq!(
            deals.len() as u64,
            expected["deals"].as_u64().unwrap(),
            "{pipeline}"
        );
    }
    for deal in
        records(&fixture, "opportunities").filter(|d| d["expected"]["outcome"] == "imported")
    {
        let expected = &deal["expected"];
        let deals = live.entries(live.pipeline(&text(expected, "pipeline")));
        let (email, values) = deals
            .iter()
            .find(|(_, values)| value_of(values, "Deal").as_deref() == deal["name"].as_str())
            .unwrap_or_else(|| panic!("{} written", deal["key"]));
        assert_eq!(
            email,
            &text(expected, "record_email").to_ascii_lowercase(),
            "{}",
            deal["key"]
        );
        assert_eq!(
            value_of(values, "Stage"),
            Some(text(expected, "stage")),
            "{}",
            deal["key"]
        );
        assert_eq!(
            value_of(values, "Revenue"),
            Some(text(expected, "revenue")),
            "{}",
            deal["key"]
        );
        for (label, value) in expected["custom"].as_object().into_iter().flatten() {
            assert_eq!(
                value_of(values, label).as_deref(),
                value.as_str(),
                "{}: {label}",
                deal["key"]
            );
        }
    }

    // Only proxied HubSpot API reads, never a tool.
    assert_only_known_calls(&live.fake);
    let requests = live.fake.requests();
    assert!(requests.iter().all(|logged| logged.tool().is_none()));
    assert!(
        requests
            .iter()
            .filter_map(|logged| logged.proxied())
            .all(|endpoint| endpoint.starts_with("https://api.hubapi.com/")),
        "every proxied read is HubSpot's API"
    );
}

/// Current behaviour, named: the HubSpot reader ignores what the plan
/// chose. One click chooses no custom fields, yet every custom property
/// is copied.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_hubspot_reader_copies_custom_properties_nobody_chose(pool: PgPool) {
    let fixture = fixture();
    let team = Uuid::now_v7();
    let owner = member(&pool, "hubspot-one-click", team).await;
    let live = Live::start(&pool).await;
    live.connect_hubspot(&owner).await;
    let report = live.one_click(&owner, ImportSource::Hubspot).await;
    assert_eq!(report.status, Some(RunStatus::Completed), "{report:?}");
    let entries: HashMap<String, Vec<(String, String)>> = live
        .contact_properties()
        .into_iter()
        .collect();
    let (email, contact) = landed_contacts(&fixture).into_iter().next().unwrap();
    let (label, value) = contact["expected"]["properties"]
        .as_object()
        .unwrap()
        .iter()
        .next()
        .unwrap();
    assert_eq!(
        value_of(&entries[&email], label).as_deref(),
        value.as_str(),
        "known gap: {label} copied though one click chose no custom fields"
    );
}

/// When Composio refuses the proxy endpoint, the failed run says why in
/// Composio's words, not that the account is unusable, and the refusal,
/// which cannot change, is not retried (so it is counted once).
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_refused_proxy_endpoint_fails_the_run_with_composios_reason(pool: PgPool) {
    let team = Uuid::now_v7();
    let owner = member(&pool, "hubspot-origin", team).await;
    let live = Live::start(&pool).await;
    live.connect_hubspot(&owner).await;
    // A toolkit whose base URL is another domain than the API the reader
    // calls, as `highlevel_mcp`'s is for HighLevel's API host.
    live.fake.set_base_url(HUBSPOT, "https://app.hubspot.com");
    let report = live.one_click(&owner, ImportSource::Hubspot).await;
    assert_eq!(report.status, Some(RunStatus::Failed), "{report:?}");
    let refused = live
        .fake
        .requests()
        .iter()
        .filter(|logged| logged.proxied().is_some() && logged.status == 400)
        .count();
    let error = report.error.unwrap_or_default();
    assert!(!error.contains("not usable"), "{error}");
    assert!(!error.contains(".rs"), "no source paths: {error}");
    assert!(!error.contains(composio_fake::API_KEY), "{error}");
    assert!(
        error.contains(composio_fake::ORIGIN_MISMATCH_SLUG) || error.contains("registrable domain"),
        "Composio's reason reaches the person: {error}"
    );
    assert_eq!(refused, 1, "a refusal that cannot change is not retried");
}
