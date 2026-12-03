use super::plan::*;
use super::*;
use import_crm::model::{
    Company, Contact, Deal, ObjectId, Owner, Pipeline, Property, Snapshot, Stage,
};

fn id(value: &str) -> ObjectId {
    ObjectId::parse(value).unwrap()
}

fn property(label: &str, value: &str) -> Property {
    Property {
        label: label.into(),
        value: value.into(),
    }
}

/// A small synthetic CRM: two companies (one known only by its contact's
/// email), a contact without email, a pipeline and two deals, one of them
/// in a pipeline the snapshot does not hold.
fn snapshot() -> Snapshot {
    Snapshot {
        account: "portal-1".into(),
        owners: vec![
            Owner {
                id: id("o1"),
                name: "Olive".into(),
                email: Some("Olive@Team.example".into()),
            },
            Owner {
                id: id("o2"),
                name: "Remy".into(),
                email: Some("remy@elsewhere.example".into()),
            },
        ],
        companies: vec![
            Company {
                id: id("c1"),
                name: "Acme".into(),
                domain: Some("https://www.Acme.example/about".into()),
                owner: Some(id("o1")),
                url: Some("https://crm.example/c1".into()),
                properties: vec![property("Tier", "Gold"), property("Stage", "Customer")],
            },
            Company {
                id: id("c2"),
                name: "Globex".into(),
                domain: None,
                owner: None,
                url: None,
                properties: Vec::new(),
            },
        ],
        contacts: vec![
            Contact {
                id: id("p1"),
                name: Some("Wile".into()),
                email: Some("wile@acme.example".into()),
                companies: vec![id("c1")],
                owner: Some(id("o2")),
                url: None,
                properties: Vec::new(),
                do_not_contact: None,
            },
            Contact {
                id: id("p2"),
                name: Some("Hank".into()),
                email: Some("hank@globex.example".into()),
                companies: vec![id("c2")],
                owner: None,
                url: None,
                properties: Vec::new(),
                do_not_contact: None,
            },
            Contact {
                id: id("p3"),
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
            stages: vec![
                Stage {
                    id: id("s1"),
                    name: "Qualified".into(),
                },
                Stage {
                    id: id("s2"),
                    name: "Won".into(),
                },
            ],
        }],
        deals: vec![
            Deal {
                id: id("d1"),
                name: "Restock".into(),
                pipeline: Some(id("sales")),
                stage: Some(id("s2")),
                amount: Some(1200.0),
                currency: Some("USD".into()),
                close_date: Some("2026-03-31".into()),
                status: Some("won".into()),
                owner: Some(id("o1")),
                companies: vec![id("c1")],
                contacts: vec![id("p1")],
                url: None,
                properties: vec![property("Quarter", "Q2")],
            },
            Deal {
                id: id("d2"),
                name: "Orphan".into(),
                pipeline: Some(id("gone")),
                stage: None,
                amount: None,
                currency: None,
                close_date: None,
                status: None,
                owner: None,
                companies: Vec::new(),
                contacts: vec![id("p2")],
                url: None,
                properties: Vec::new(),
            },
        ],
        warnings: vec!["Skipped one record.".into()],
    }
}

fn object(rows: &[PlanRow], key: &str) -> CrmObject {
    let row = rows.iter().find(|row| row.foreign_id == key).unwrap();
    serde_json::from_value::<CrmMeta>(row.metadata.clone())
        .unwrap()
        .object
}

#[test]
fn a_snapshot_plans_pipelines_before_the_records_they_hold() {
    let rows = rows(ImportSource::Hubspot, &snapshot(), true).unwrap();
    let keys: Vec<&str> = rows.iter().map(|row| row.foreign_id.as_str()).collect();
    assert_eq!(
        keys,
        [
            "list:portal-1:companies",
            "without-email:portal-1",
            "pipeline:portal-1:sales",
            "unsorted:portal-1",
            "company:portal-1:c1",
            "company:portal-1:c2",
            "contact:portal-1:p1",
            "contact:portal-1:p2",
            "contact:portal-1:p3",
            "deal:portal-1:d1",
            "deal:portal-1:d2",
        ]
    );
    let deal = rows
        .iter()
        .find(|row| row.foreign_id == "deal:portal-1:d1")
        .unwrap();
    assert_eq!(
        deal.parent_foreign_id.as_deref(),
        Some("pipeline:portal-1:sales")
    );
    let first: CrmMeta = serde_json::from_value(rows[0].metadata.clone()).unwrap();
    assert_eq!(first.warnings[0], "Skipped one record.");
    assert!(
        first.warnings[1].contains("HubSpot contacts without email"),
        "{:?}",
        first.warnings
    );
    assert!(first.plan.shared);
    assert_eq!(
        first.plan.decision,
        Some(crate::domain::models::NotionDecision::Copy)
    );
}

#[test]
fn companies_are_keyed_by_a_bare_domain_or_their_contacts_email_domain() {
    let rows = rows(ImportSource::Hubspot, &snapshot(), true).unwrap();
    let CrmObject::Company(acme) = object(&rows, "company:portal-1:c1") else {
        panic!("not a company");
    };
    assert_eq!(acme.domain.as_deref(), Some("acme.example"));
    assert_eq!(acme.entry.owner.as_deref(), Some("olive@team.example"));
    // A custom field named like a standard one goes to Details.
    assert_eq!(
        acme.entry.values,
        [
            ("Source".to_owned(), "https://crm.example/c1".to_owned()),
            ("Tier".to_owned(), "Gold".to_owned()),
            ("Details".to_owned(), "Stage: Customer".to_owned()),
        ]
    );
    let CrmObject::Company(globex) = object(&rows, "company:portal-1:c2") else {
        panic!("not a company");
    };
    assert_eq!(globex.domain.as_deref(), Some("globex.example"));
    let CrmObject::Contact(hank) = object(&rows, "contact:portal-1:p2") else {
        panic!("not a contact");
    };
    assert_eq!(hank.company_name, "Globex");
    let CrmObject::Pipeline(list) = object(&rows, "list:portal-1:companies") else {
        panic!("not a pipeline");
    };
    assert_eq!(list.name, "HubSpot companies");
    let names: Vec<&str> = list.fields.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["Source", "Tier", "Details"]);
}

#[test]
fn deals_carry_their_stage_and_fall_back_to_text() {
    let rows = rows(ImportSource::Pipedrive, &snapshot(), false).unwrap();
    let CrmObject::Pipeline(sales) = object(&rows, "pipeline:portal-1:sales") else {
        panic!("not a pipeline");
    };
    assert_eq!(sales.stages, ["Qualified", "Won"]);
    assert!(!sales.team);
    assert!(sales.fields.iter().any(|(name, _)| name == "Quarter"));
    let CrmObject::Deal(restock) = object(&rows, "deal:portal-1:d1") else {
        panic!("not a deal");
    };
    assert_eq!(restock.pipeline, "pipeline:portal-1:sales");
    assert_eq!(restock.companies, ["company:portal-1:c1"]);
    assert_eq!(
        restock.contacts,
        [(
            "contact:portal-1:p1".to_owned(),
            "wile@acme.example".to_owned()
        )]
    );
    let value = |name: &str| {
        restock
            .entry
            .values
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(value("Stage"), Some("Won"));
    assert_eq!(value("Revenue"), Some("1200"));
    assert_eq!(value("Close date"), Some("2026-03-31"));
    assert_eq!(value("Quarter"), Some("Q2"));
    assert_eq!(
        restock.fallback,
        [
            ("Deal".to_owned(), "Restock".to_owned()),
            ("Stage".to_owned(), "Won".to_owned()),
            (
                "Details".to_owned(),
                "Revenue: 1200\nClose date: 2026-03-31\nStatus: won\nCurrency: USD\nContacts: wile@acme.example\nQuarter: Q2".to_owned()
            ),
        ]
    );
    let CrmObject::Pipeline(unsorted) = object(&rows, "unsorted:portal-1") else {
        panic!("not a pipeline");
    };
    assert_eq!(unsorted.name, "Pipedrive deals");
    assert!(unsorted.stages.is_empty());
}

#[test]
fn owners_go_on_owner_only_when_they_are_teammates() {
    let teammates = HashSet::from(["olive@team.example".to_owned()]);
    let entry = EntryValues {
        values: vec![("Deal".into(), "Restock".into())],
        owner: Some("olive@team.example".into()),
    };
    assert_eq!(
        entry_values(&entry, &teammates),
        [
            ("Deal".to_owned(), "Restock".to_owned()),
            ("Owner".to_owned(), "olive@team.example".to_owned()),
        ]
    );
    let outsider = EntryValues {
        values: vec![("Details".into(), "Tier: Gold".into())],
        owner: Some("remy@elsewhere.example".into()),
    };
    assert_eq!(
        entry_values(&outsider, &teammates),
        [(
            "Details".to_owned(),
            "Tier: Gold\nOwner: remy@elsewhere.example".to_owned()
        )]
    );
}

#[test]
fn bare_domains_come_from_urls_hosts_and_emails() {
    assert_eq!(
        bare_domain("https://www.acme.example/x?y").as_deref(),
        Some("acme.example")
    );
    assert_eq!(
        bare_domain("Wile@Acme.Example").as_deref(),
        Some("acme.example")
    );
    assert_eq!(
        bare_domain("acme.example:8080").as_deref(),
        Some("acme.example")
    );
    assert_eq!(bare_domain("localhost"), None);
    assert_eq!(bare_domain("not a domain.example"), None);
}

#[test]
fn two_accounts_with_the_same_record_ids_never_share_a_key() {
    let first = rows(ImportSource::Hubspot, &snapshot(), true).unwrap();
    let mut other = snapshot();
    other.account = "portal-2".into();
    let mut second = rows(ImportSource::Hubspot, &other, true).unwrap();
    let first_keys: HashSet<&str> = first.iter().map(|row| row.foreign_id.as_str()).collect();
    assert!(
        second
            .iter()
            .all(|row| !first_keys.contains(row.foreign_id.as_str())),
        "the same record ids in two accounts must not collide"
    );

    // A teammate's copy from the first account is never linked into the second.
    let copies: Vec<ImportEntity> = first
        .iter()
        .map(|row| ImportEntity {
            id: Uuid::now_v7(),
            user_id: "macro|teammate@team.example".into(),
            team_id: Some(Uuid::now_v7()),
            source: ImportSource::Hubspot,
            kind: row.kind,
            foreign_id: row.foreign_id.clone(),
            parent_id: None,
            review_id: None,
            status: ImportStatus::Imported,
            initiator: crate::domain::models::Initiator::OneClick,
            metadata: row.metadata.clone(),
            entity_id: Some("entity".into()),
            entity_type: Some("crm_pipeline".into()),
            last_error: None,
            waiting_on: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        })
        .collect();
    let mut same = first.clone();
    link_existing(&mut same, &copies).unwrap();
    assert!(same.iter().any(|row| {
        serde_json::from_value::<CrmMeta>(row.metadata.clone())
            .unwrap()
            .plan
            .already_imported
            .is_some()
    }));
    link_existing(&mut second, &copies).unwrap();
    for row in &second {
        let meta: CrmMeta = serde_json::from_value(row.metadata.clone()).unwrap();
        assert!(meta.plan.already_imported.is_none(), "{}", row.foreign_id);
    }

    let mut unnamed = snapshot();
    unnamed.account = String::new();
    assert!(rows(ImportSource::Hubspot, &unnamed, true).is_err());
}

/// Pipelines whose deals name no company the snapshot holds track
/// contacts; a pipeline with company deals tracks companies.
#[test]
fn per_person_deals_track_their_contact() {
    let rows = rows(ImportSource::Hubspot, &snapshot(), true).unwrap();
    let CrmObject::Pipeline(sales) = object(&rows, "pipeline:portal-1:sales") else {
        panic!("not a pipeline");
    };
    assert_eq!(sales.record_type, CrmRecordType::Company);
    let CrmObject::Pipeline(unsorted) = object(&rows, "unsorted:portal-1") else {
        panic!("not a pipeline");
    };
    assert_eq!(unsorted.record_type, CrmRecordType::Contact);
    let CrmObject::Deal(orphan) = object(&rows, "deal:portal-1:d2") else {
        panic!("not a deal");
    };
    assert_eq!(orphan.tracks, CrmRecordType::Contact);
    let CrmObject::Deal(restock) = object(&rows, "deal:portal-1:d1") else {
        panic!("not a deal");
    };
    assert_eq!(restock.tracks, CrmRecordType::Company);
}

/// Contacts sharing an email are merged into the first one's entry in the
/// snapshot's order: empty fields filled, tags united, lines kept,
/// differing values side by side; the duplicate writes no entry of its
/// own, and the plan says so.
#[test]
fn duplicate_emails_merge_into_the_first_record() {
    let mut snapshot = snapshot();
    snapshot.contacts[0].properties = vec![
        property("Tags", "vip, west"),
        property("Loan type", "Purchase"),
        property("Tasks", "Open: call back"),
    ];
    let mut duplicate = snapshot.contacts[0].clone();
    duplicate.id = id("p9");
    duplicate.name = Some("Wile Again".into());
    duplicate.email = Some("WILE@acme.example".into());
    duplicate.url = Some("https://crm.example/p9".into());
    duplicate.properties = vec![
        property("Tags", "west, renewal"),
        property("Loan type", "Refinance"),
        property("Score", "7"),
        property("Tasks", "Done: send rates"),
    ];
    snapshot.contacts.push(duplicate);
    let rows = rows(ImportSource::Gohighlevel, &snapshot, true).unwrap();
    let CrmObject::Contact(first) = object(&rows, "contact:portal-1:p1") else {
        panic!("not a contact");
    };
    let value = |name: &str| {
        first
            .properties
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.clone())
    };
    assert_eq!(value("Tags").as_deref(), Some("vip, west, renewal"));
    assert_eq!(value("Loan type").as_deref(), Some("Purchase; Refinance"));
    assert_eq!(value("Score").as_deref(), Some("7"));
    assert_eq!(
        value("Tasks").as_deref(),
        Some("Open: call back\nDone: send rates")
    );
    assert!(
        value("Details").is_some_and(|details| details.contains("https://crm.example/p9")),
        "{:?}",
        first.properties
    );
    let CrmObject::Contact(second) = object(&rows, "contact:portal-1:p9") else {
        panic!("not a contact");
    };
    assert_eq!(second.email.as_deref(), Some("wile@acme.example"));
    assert!(second.properties.is_empty() && second.list.is_none());
    let first_row: CrmMeta = serde_json::from_value(rows[0].metadata.clone()).unwrap();
    assert!(
        first_row
            .warnings
            .iter()
            .any(|warning| warning.contains("wile@acme.example") && warning.contains("Wile Again")),
        "{:?}",
        first_row.warnings
    );
}

/// A contact without email is a row of the table of contacts without
/// email, with its source id and every field; a deal whose only contact
/// lacks an email names that table.
#[test]
fn contacts_without_email_are_rows_of_their_table() {
    let mut snapshot = snapshot();
    snapshot.contacts[2].properties = vec![property("Phone", "+15550100"), property("Tier", "B")];
    snapshot.deals[1].contacts = vec![id("p3")];
    let rows = rows(ImportSource::Gohighlevel, &snapshot, true).unwrap();
    let CrmObject::Table(table) = object(&rows, "without-email:portal-1") else {
        panic!("not a table");
    };
    assert_eq!(table.name, "GoHighLevel contacts without email");
    assert_eq!(table.rows.len(), 1);
    assert_eq!(table.rows[0].name, "No Email");
    assert_eq!(
        table.rows[0].values,
        [
            ("Source id".to_owned(), "p3".to_owned()),
            ("Phone".to_owned(), "+15550100".to_owned()),
            ("Deals".to_owned(), "Orphan".to_owned()),
            ("Details".to_owned(), "Phone: +15550100\nTier: B".to_owned()),
        ]
    );
    let CrmObject::Contact(contact) = object(&rows, "contact:portal-1:p3") else {
        panic!("not a contact");
    };
    assert_eq!(
        contact.without_email.as_deref(),
        Some("without-email:portal-1")
    );
    let CrmObject::Deal(orphan) = object(&rows, "deal:portal-1:d2") else {
        panic!("not a deal");
    };
    assert_eq!(
        orphan.contacts_without_email.as_deref(),
        Some("GoHighLevel contacts without email")
    );
}

/// Contacts' custom fields are planned as contact properties: no contact
/// record list, one property per field, a value per contact, and fields past
/// the cap in Details.
#[test]
fn contact_custom_fields_are_planned_as_contact_properties() {
    let mut snapshot = snapshot();
    snapshot.contacts[0].properties = vec![
        property("UTM Source", "search"),
        property("AMG Asset", "Guide"),
    ];
    snapshot.contacts[1].properties = vec![property("UTM Source", "referral")];
    let planned = rows(ImportSource::Gohighlevel, &snapshot, true).unwrap();
    for row in &planned {
        let meta: CrmMeta = serde_json::from_value(row.metadata.clone()).unwrap();
        if let CrmObject::Pipeline(pipeline) = meta.object {
            assert_ne!(pipeline.name, "GoHighLevel contacts", "no contact record list");
        }
    }
    let contact = |key: &str| {
        let CrmObject::Contact(contact) = object(&planned, key) else {
            panic!("not a contact");
        };
        contact
    };
    let wile = contact("contact:portal-1:p1");
    assert_eq!(wile.list, None);
    assert_eq!(
        wile.properties,
        [
            ("UTM Source".to_owned(), "search".to_owned()),
            ("AMG Asset".to_owned(), "Guide".to_owned()),
        ]
    );
    assert_eq!(
        contact("contact:portal-1:p2").properties,
        [("UTM Source".to_owned(), "referral".to_owned())]
    );
    // One definition per field across the contacts.
    let mut names: Vec<String> = planned
        .iter()
        .filter_map(|row| match object(&planned, &row.foreign_id) {
            CrmObject::Contact(contact) => Some(contact.properties),
            _ => None,
        })
        .flatten()
        .map(|(name, _)| name)
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(names, ["AMG Asset", "UTM Source"]);

    // Past the cap, a field's value goes in Details.
    let mut many = MAX_CUSTOM_FIELDS;
    let mut snapshot = self::snapshot();
    snapshot.contacts[0].properties = (0..=many)
        .map(|index| property(&format!("Field {index}"), &format!("v{index}")))
        .collect();
    many += 1;
    let capped = rows(ImportSource::Gohighlevel, &snapshot, true).unwrap();
    let CrmObject::Contact(wile) = object(&capped, "contact:portal-1:p1") else {
        panic!("not a contact");
    };
    assert_eq!(wile.properties.len(), many);
    let (last, details) = wile.properties.last().unwrap();
    assert_eq!(last, "Details");
    assert!(details.contains("Field 30: v30"), "{details}");
}
