use uuid::Uuid;

use super::matching::{Decision, decide};
use super::models::{
    ExternalId, FeedError, Identity, IdentityKind, OnBackward, StageMove, StageRule,
};
use super::normalize::{email, externals, phone, sensitive_field};
use super::ports::MatchedIdentity;
use super::stages::{self, StageDecision};

fn refused<T: std::fmt::Debug>(result: Result<T, FeedError>) -> bool {
    matches!(result, Err(FeedError::Invalid(_)))
}

#[test]
fn phones_in_mixed_spellings_become_one_e164_number() {
    for raw in [
        "3035550142",
        "(303) 555-0142",
        "303.555.0142",
        "303-555-0142",
        " 1 303 555 0142 ",
        "+1 (303) 555-0142",
        "tel:+13035550142",
        "001 303 555 0142",
    ] {
        assert_eq!(phone(raw, "US").unwrap(), "+13035550142", "{raw}");
    }
    assert_eq!(phone("303 555 0142", "ca").unwrap(), "+13035550142");
    // A country code is kept as written.
    assert_eq!(phone("+44 20 7946 0958", "US").unwrap(), "+442079460958");
}

#[test]
fn phones_that_cannot_be_read_are_refused_not_guessed() {
    for raw in [
        "",
        "555-0142",
        "303-555-0142 ext 9",
        "303-555-0142x9",
        "call me",
        "30355501420",
        "+1 303 555 014",
        // Not a North American number: area codes and exchanges start 2 to 9.
        "103-555-0142",
        "303-155-0142",
        "+0 303 555 0142",
        "303+5550142",
    ] {
        assert!(refused(phone(raw, "US")), "{raw}");
    }
    // Without a country code, only the US and Canada are read.
    assert!(refused(phone("020 7946 0958", "GB")));
}

#[test]
fn emails_are_trimmed_and_lowercased() {
    assert_eq!(
        email("  Dana.Reed@Example.COM ").unwrap(),
        "dana.reed@example.com"
    );
    assert!(refused(email("dana.reed")));
}

#[test]
fn outside_ids_keep_their_text_and_need_a_slug_source() {
    let read = externals(&[
        ExternalId {
            source: "los_loan_id".into(),
            id: " 000123 ".into(),
        },
        ExternalId {
            source: "los-loan-guid".into(),
            id: "{A1-B2}".into(),
        },
    ])
    .unwrap();
    // Never read as a number: the leading zeros stay.
    assert_eq!(read[0].value, "000123");
    assert_eq!(read[1].source, "los-loan-guid");
    for source in ["", "LOS", "los id", "-los", &"a".repeat(65)] {
        assert!(
            refused(externals(&[ExternalId {
                source: source.into(),
                id: "1".into()
            }])),
            "{source}"
        );
    }
    assert!(refused(externals(&[ExternalId {
        source: "los".into(),
        id: "  ".into()
    }])));
}

#[test]
fn sensitive_fields_are_known_by_name_and_lookalikes_are_not() {
    for name in [
        "SSN",
        "Borrower SSN",
        "Social Security Number",
        "Date of Birth",
        "DOB",
        "Birthdate",
        "Tax ID",
        "ITIN",
        "Credit Score",
        "FICO",
        "Driver's License",
        "Passport No.",
        "Bank Account",
        "Routing Number",
        "Card Number",
        "Password",
        "PIN",
    ] {
        assert!(sensitive_field(name), "{name}");
    }
    for name in [
        "Stage",
        "Loan Number",
        "Loan Amount",
        "Closing Date",
        "Pinned",
        "Listing",
        "Business",
        "Assignee",
        "Property Address",
    ] {
        assert!(!sensitive_field(name), "{name}");
    }
}

fn rule(on_backward: OnBackward) -> StageRule {
    StageRule {
        order: vec![
            "New".into(),
            "Submitted".into(),
            "Approved".into(),
            "Funded".into(),
        ],
        terminal: vec!["Funded".into(), "Denied".into()],
        any_time: vec!["Withdrawn".into(), "Denied".into()],
        on_backward,
    }
}

#[test]
fn stages_only_move_forward() {
    let skip = rule(OnBackward::Skip);
    let go = |current: Option<&str>, wanted: &str| stages::decide(&skip, current, wanted);
    assert_eq!(go(None, "New"), StageDecision::Go(StageMove::Moved));
    assert_eq!(
        go(Some("New"), "Approved"),
        StageDecision::Go(StageMove::Moved)
    );
    assert_eq!(
        go(Some("approved"), "Approved"),
        StageDecision::Go(StageMove::Unchanged)
    );
    assert_eq!(
        go(Some("Approved"), "Submitted"),
        StageDecision::Go(StageMove::SkippedBackward)
    );
    assert_eq!(
        stages::decide(&rule(OnBackward::Refuse), Some("Approved"), "Submitted"),
        StageDecision::RefuseBackward
    );
    // A stage the rule does not place holds nothing back.
    assert_eq!(
        go(Some("Imported"), "New"),
        StageDecision::Go(StageMove::Moved)
    );
    assert_eq!(go(Some("New"), "Imported"), StageDecision::Unnamed);
}

#[test]
fn terminal_stages_never_move_and_exits_are_open_until_then() {
    let skip = rule(OnBackward::Skip);
    let go = |current: Option<&str>, wanted: &str| stages::decide(&skip, current, wanted);
    for wanted in ["New", "Withdrawn", "Denied"] {
        assert_eq!(
            go(Some("Funded"), wanted),
            StageDecision::Go(StageMove::KeptTerminal),
            "{wanted}"
        );
    }
    assert_eq!(
        go(Some("Denied"), "Approved"),
        StageDecision::Go(StageMove::KeptTerminal)
    );
    // An exit is entered from any stage that is not terminal, and left again.
    assert_eq!(
        go(Some("Approved"), "Withdrawn"),
        StageDecision::Go(StageMove::Moved)
    );
    assert_eq!(
        go(Some("New"), "Denied"),
        StageDecision::Go(StageMove::Moved)
    );
    assert_eq!(
        go(Some("Withdrawn"), "Submitted"),
        StageDecision::Go(StageMove::Moved)
    );
}

fn identity(kind: IdentityKind, value: &str) -> Identity {
    Identity {
        kind,
        source: String::new(),
        value: value.to_owned(),
    }
}

fn held(kind: IdentityKind, value: &str, contact: Uuid) -> MatchedIdentity {
    MatchedIdentity {
        identity: identity(kind, value),
        contact_id: contact,
        hidden: false,
    }
}

#[test]
fn the_strongest_identifier_decides_and_disagreement_is_never_a_match() {
    use IdentityKind::{Email, External, Phone};
    let (ada, ben) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let (id, mail, phone) = (
        identity(External, "B-1"),
        identity(Email, "ada@example.com"),
        identity(Phone, "+13035550142"),
    );
    let all = [id.clone(), mail.clone(), phone.clone()];
    let on = |identity: &Identity, contact| held(identity.kind, &identity.value, contact);

    assert_eq!(decide(&[], &all, false), Decision::NoMatch);
    // Each identifier alone finds its contact.
    for one in &all {
        assert_eq!(
            decide(&[on(one, ada)], std::slice::from_ref(one), false),
            Decision::Contact(ada)
        );
    }
    // All three on one contact agree; a phone the contact shares with
    // someone else still agrees.
    assert_eq!(
        decide(
            &[
                on(&id, ada),
                on(&mail, ada),
                on(&phone, ada),
                on(&phone, ben)
            ],
            &all,
            false
        ),
        Decision::Contact(ada)
    );
    // The email is one contact's and the phone another's: nobody is picked.
    assert!(matches!(
        decide(&[on(&mail, ada), on(&phone, ben)], &all[1..], false),
        Decision::Uncertain("identifiers_match_different_contacts", contacts) if contacts == vec![ada, ben]
    ));
    assert!(matches!(
        decide(&[on(&id, ada), on(&mail, ben)], &all[..2], false),
        Decision::Uncertain("identifiers_match_different_contacts", _)
    ));
    assert!(matches!(
        decide(&[on(&mail, ada), on(&mail, ben)], &all[1..2], false),
        Decision::Uncertain("several_contacts_match", _)
    ));
    // A phone several people hold picks nobody.
    assert!(matches!(
        decide(&[on(&phone, ada), on(&phone, ben)], &all[2..], false),
        Decision::Uncertain("phone_shared_by_several_contacts", _)
    ));
}

#[test]
fn a_feed_never_adds_a_way_to_reach_someone_on_its_own_word() {
    use IdentityKind::{Email, External, Phone};
    let ada = Uuid::from_u128(1);
    let (id, mail, phone) = (
        identity(External, "B-1"),
        identity(Email, "ada@example.com"),
        identity(Phone, "+13035550142"),
    );
    let on = |identity: &Identity| held(identity.kind, &identity.value, ada);
    // A lone phone match with an email beside it: whoever knows the number
    // must not put their email on its contact, whether or not the contact
    // has one already.
    assert!(matches!(
        decide(&[on(&phone)], &[mail.clone(), phone.clone()], false),
        Decision::Uncertain("phone_matches_contact_with_other_email", _)
    ));
    // Found by email or outside id, with a phone or an email the contact
    // does not hold: left for a person, naming that contact.
    for (found, brings) in [(&mail, &phone), (&id, &phone), (&id, &mail)] {
        assert_eq!(
            decide(&[on(found)], &[found.clone(), brings.clone()], false),
            Decision::Uncertain("new_phone_or_email_for_contact", vec![ada])
        );
    }
    // A new outside id beside a matched email is theirs.
    assert_eq!(
        decide(&[on(&mail)], &[id, mail.clone()], false),
        Decision::Contact(ada)
    );
}

#[test]
fn a_match_on_a_hidden_contact_is_only_for_those_who_may_see_it() {
    let ada = Uuid::from_u128(1);
    let mail = identity(IdentityKind::Email, "ada@example.com");
    let hidden = MatchedIdentity {
        hidden: true,
        ..held(mail.kind, &mail.value, ada)
    };
    let incoming = std::slice::from_ref(&mail);
    assert_eq!(
        decide(std::slice::from_ref(&hidden), incoming, false),
        Decision::Hidden
    );
    assert_eq!(decide(&[hidden], incoming, true), Decision::Contact(ada));
}
