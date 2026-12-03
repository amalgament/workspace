use super::*;
use std::cell::RefCell;

fn contact(value: Value) -> WireContact {
    serde_json::from_value(value).unwrap()
}

fn records(contacts: Vec<WireContact>, notes: Vec<Vec<WireNote>>) -> Records {
    Records {
        users: Vec::new(),
        fields: Vec::new(),
        pipelines: Vec::new(),
        businesses: Vec::new(),
        contacts,
        notes,
        tasks: Vec::new(),
        opportunities: Vec::new(),
    }
}

#[test]
fn notes_past_the_limit_are_dropped_with_a_warning() {
    let notes: Vec<WireNote> = (0..MAX_ACTIVITY + 3)
        .map(|n| {
            serde_json::from_value(serde_json::json!({
                "body": format!("note {n}"),
                "dateAdded": "2026-01-05T10:00:00Z"
            }))
            .unwrap()
        })
        .collect();
    let warnings = RefCell::new(Vec::new());
    let snapshot = build(
        "loc_test1",
        records(
            vec![contact(serde_json::json!({ "id": "con_1" }))],
            vec![notes],
        ),
        &HashSet::new(),
        &|warning| warnings.borrow_mut().push(warning),
    );

    let notes: Vec<&Property> = snapshot.contacts[0]
        .properties
        .iter()
        .filter(|p| p.label == "Notes")
        .collect();
    assert_eq!(notes.len(), 1, "one field, not one per note");
    assert_eq!(notes[0].value.lines().count(), MAX_ACTIVITY);
    assert!(notes[0].value.starts_with("2026-01-05: note 0\n"));
    assert_eq!(warnings.borrow().len(), 1);
}

#[test]
fn a_contact_without_a_name_or_values_keeps_only_its_link_and_dnd() {
    let snapshot = build(
        "loc_test1",
        records(
            vec![contact(serde_json::json!({
                "id": "con_1",
                "contactName": "  ",
                "email": "",
                "tags": ["", " "],
                "customFields": [{ "id": "cf_x", "value": null }]
            }))],
            Vec::new(),
        ),
        &HashSet::from(["cf_x".to_owned()]),
        &|_| {},
    );
    let only = &snapshot.contacts[0];
    assert_eq!(only.name, None);
    assert_eq!(only.email, None);
    let labels: Vec<&str> = only.properties.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(labels, ["Do not contact"], "only its do-not-contact state");
    assert!(only.companies.is_empty());
}

#[test]
fn an_opportunity_without_a_contact_has_no_company() {
    let mut input = records(Vec::new(), Vec::new());
    input.opportunities = vec![
        serde_json::from_value(serde_json::json!({
            "id": "opp_1",
            "name": "",
            "status": "won"
        }))
        .unwrap(),
    ];
    let snapshot = build("loc_test1", input, &HashSet::new(), &|_| {});
    let deal = &snapshot.deals[0];
    assert_eq!(deal.name, "Opportunity opp_1");
    assert!(deal.companies.is_empty());
    assert!(deal.contacts.is_empty());
}

fn dnd_of(contact_json: Value) -> (String, Option<String>) {
    let snapshot = build(
        "loc_test1",
        records(vec![contact(contact_json)], Vec::new()),
        &HashSet::new(),
        &|_| {},
    );
    let value = |label: &str| {
        snapshot.contacts[0]
            .properties
            .iter()
            .find(|p| p.label == label)
            .map(|p| p.value.clone())
    };
    (
        value(DO_NOT_CONTACT).expect("always present"),
        value(DO_NOT_CONTACT_CHANNELS),
    )
}

#[test]
fn do_not_contact_carries_the_contact_and_its_channels() {
    let cases = [
        (
            serde_json::json!({ "id": "c", "dnd": true, "dndSettings": {} }),
            ("Yes", Some("All channels")),
        ),
        (
            serde_json::json!({ "id": "c", "dnd": false, "dndSettings": {
                "Email": { "status": "active" }, "WhatsApp": { "status": "permanent" },
                "SMS": { "status": "inactive" }
            } }),
            ("Yes", Some("Email, WhatsApp (permanent)")),
        ),
        (
            serde_json::json!({ "id": "c", "dnd": false, "dndSettings": {
                "SMS": { "status": "inactive" }, "Email": { "status": "INACTIVE" },
                "Call": { "status": "inactive" }, "WhatsApp": { "status": "inactive" },
                "GMB": { "status": "inactive" }
            } }),
            ("No", None),
        ),
        // A channel not stated is unknown, so the contact is too.
        (
            serde_json::json!({ "id": "c", "dnd": false, "dndSettings": {
                "SMS": { "status": "inactive" }, "GMB": { "status": "INACTIVE" }
            } }),
            ("Unknown", None),
        ),
        (
            serde_json::json!({ "id": "c", "dnd": false, "dndSettings": {} }),
            ("Unknown", None),
        ),
        // A block on one channel wins over an unreadable one elsewhere.
        (
            serde_json::json!({ "id": "c", "dndSettings": {
                "FB": { "status": "active" }, "Call": { "status": "maybe" }
            } }),
            ("Yes", Some("FB")),
        ),
    ];
    for (input, (state, channels)) in cases {
        let (got_state, got_channels) = dnd_of(input.clone());
        assert_eq!(
            (got_state.as_str(), got_channels.as_deref()),
            (state, channels),
            "{input}"
        );
    }
}

/// Mutation guard: every way of not knowing reads Unknown, never No, and
/// never drops the contact.
#[test]
fn an_unreadable_do_not_contact_is_unknown_never_no() {
    for input in [
        serde_json::json!({ "id": "c" }),
        serde_json::json!({ "id": "c", "dnd": false }),
        serde_json::json!({ "id": "c", "dndSettings": {} }),
        serde_json::json!({ "id": "c", "dnd": null, "dndSettings": {} }),
        serde_json::json!({ "id": "c", "dnd": "false", "dndSettings": {} }),
        serde_json::json!({ "id": "c", "dnd": false, "dndSettings": "none" }),
        serde_json::json!({ "id": "c", "dnd": false, "dndSettings": { "SMS": {} } }),
        serde_json::json!({ "id": "c", "dnd": false, "dndSettings": { "SMS": { "status": "paused" } } }),
        serde_json::json!({ "id": "c", "dnd": false, "dndSettings": { "SMS": "inactive" } }),
    ] {
        assert_eq!(
            dnd_of(input.clone()),
            ("Unknown".to_owned(), None),
            "{input}"
        );
    }
}

#[test]
fn custom_fields_off_the_allowlist_are_named_never_valued() {
    let mut input = records(
        vec![contact(serde_json::json!({
            "id": "con_1",
            "customFields": [
                { "id": "cf_loan1", "value": "Loan 12345" },
                { "id": "cf_note1", "value": "Private text" }
            ]
        }))],
        Vec::new(),
    );
    input.fields = serde_json::from_value(serde_json::json!([
        { "id": "cf_loan1", "name": "Loan number", "fieldKey": "contact.loan_number" },
        { "id": "cf_note1", "name": "Borrower notes", "fieldKey": "contact.borrower_notes" }
    ]))
    .unwrap();
    let warnings = RefCell::new(Vec::new());
    let snapshot = build(
        "loc_test1",
        input,
        &HashSet::from(["cf_loan1".to_owned()]),
        &|warning| warnings.borrow_mut().push(warning),
    );
    let values: Vec<(&str, &str)> = snapshot.contacts[0]
        .properties
        .iter()
        .map(|p| (p.label.as_str(), p.value.as_str()))
        .collect();
    assert!(
        values.contains(&("Loan number", "Loan 12345")),
        "allowed by id"
    );
    assert!(!values.iter().any(|(label, _)| *label == "Borrower notes"));
    let warnings = warnings.into_inner();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("Borrower notes (contact.borrower_notes)"));
    assert!(!warnings[0].contains("Private text"));
    assert!(!warnings[0].contains("Loan number"));
}

fn channels_of(contact_json: Value) -> DoNotContact {
    let snapshot = build(
        "loc_test1",
        records(vec![contact(contact_json)], Vec::new()),
        &HashSet::new(),
        &|_| {},
    );
    snapshot.contacts[0]
        .do_not_contact
        .clone()
        .expect("every HighLevel contact carries it")
}

/// Each channel keeps its own state: a block on one never clears another,
/// an unstated channel is unknown, and allowed needs `dnd` false and the
/// channel stated inactive.
#[test]
fn do_not_contact_is_kept_per_channel() {
    use ContactChannel::{Call, Email, Sms, Whatsapp};
    use ContactPermission::{Allowed, Blocked, Unknown};
    let everywhere = channels_of(serde_json::json!({ "id": "c", "dnd": true }));
    for channel in ContactChannel::ALL {
        assert_eq!(everywhere.on(channel), Blocked, "{channel:?}");
    }

    let mixed = channels_of(
        serde_json::json!({ "id": "c", "dnd": false, "dndSettings": {
        "Email": { "status": "inactive" }, "SMS": { "status": "active" },
        "Call": { "status": "permanent" }
    } }),
    );
    assert_eq!(
        [Email, Sms, Call, Whatsapp].map(|channel| mixed.on(channel)),
        [Allowed, Blocked, Blocked, Unknown]
    );

    // Without `dnd` false, even an inactive channel is not known allowed.
    let unsure = channels_of(serde_json::json!({ "id": "c", "dndSettings": {
        "Email": { "status": "inactive" }
    } }));
    assert_eq!(unsure.on(Email), Unknown);
    let nothing = channels_of(serde_json::json!({ "id": "c" }));
    for channel in ContactChannel::ALL {
        assert_eq!(nothing.on(channel), Unknown, "{channel:?}");
    }
}

/// Every email and phone the contact has is kept, so any of them is
/// checked, not only the first.
#[test]
fn every_address_a_contact_has_is_kept() {
    let dnd = channels_of(serde_json::json!({
        "id": "c",
        "email": "Pat@Example.com",
        "additionalEmails": ["pat.work@example.com", { "email": "pat@example.com" }, ""],
        "phone": "+1 555 010 0001",
        "additionalPhones": [{ "phone": "+15550100002" }, 42]
    }));
    assert_eq!(dnd.emails, vec!["Pat@Example.com", "pat.work@example.com"]);
    assert_eq!(dnd.phones, vec!["+1 555 010 0001", "+15550100002"]);
}

/// Opportunity custom field values read whichever key carries them: the
/// documented `fieldValue`, a key named for the value's type, or several
/// keys with all but one null.
#[test]
fn a_custom_field_value_reads_from_typed_keys() {
    for (wire, want) in [
        (
            serde_json::json!({ "id": "cf_1", "fieldValue": "North" }),
            "North",
        ),
        (
            serde_json::json!({ "id": "cf_1", "fieldValueString": "North" }),
            "North",
        ),
        (
            serde_json::json!({ "id": "cf_1", "fieldValueNumber": 0.5 }),
            "0.5",
        ),
        (
            serde_json::json!({ "id": "cf_1", "fieldValueArray": ["Yes"] }),
            "Yes",
        ),
        (
            serde_json::json!({ "id": "cf_1", "fieldValueDate": "2027-10-22" }),
            "2027-10-22",
        ),
        (
            serde_json::json!({ "id": "cf_1", "fieldValueString": null, "fieldValueNumber": 12 }),
            "12",
        ),
    ] {
        let field: WireFieldValue = serde_json::from_value(wire.clone()).unwrap();
        let property = read::property("Field", field.value());
        assert_eq!(
            property.map(|property| property.value).as_deref(),
            Some(want),
            "{wire}"
        );
    }
}
