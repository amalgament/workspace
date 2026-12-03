//! Tests.

use super::{has_held_action_value, reachable_values};

#[test]
fn a_nested_opaque_text_action_is_held() {
    assert!(has_held_action_value(&serde_json::json!({
        "payload": {"action": "send_sms", "contactId": "123"}
    })));
    assert!(!has_held_action_value(&serde_json::json!({
        "payload": {"action": "update_record", "contactId": "123"}
    })));
}

#[test]
fn email_and_phone_values_are_found_under_any_name() {
    let (emails, phones) = reachable_values(&serde_json::json!({
        "note": "docs in",
        "contact": "a@example.com; b@example.com",
        "nested": [{"x": "+1 (555) 000-1111"}, {"y": 5_550_002_222_u64}],
        "loan": "L-1",
        "amount": 250_000,
    }));
    assert_eq!(emails, vec!["a@example.com", "b@example.com"]);
    assert_eq!(phones, vec!["+1 (555) 000-1111", "5550002222"]);
}

#[test]
fn values_that_are_not_phones_are_not_read_as_phones() {
    let (emails, phones) = reachable_values(&serde_json::json!({
        // A 13-digit epoch in milliseconds: no phone.
        "updated": 1_794_850_974_393_u64,
        "when": "1794850974393",
        // Loan numbers do-not-contact cannot read as phones.
        "loanNumber": "LN-2026-0042",
        "loan_number": 202_611_160_042_u64,
        // A money string.
        "price": "1,234,567.89",
        // An email under any key is read.
        "owner_id": "held@example.com",
    }));
    assert_eq!(phones, Vec::<String>::new());
    assert_eq!(emails, vec!["held@example.com"]);
}

#[test]
fn no_key_name_exempts_a_phone() {
    for key in [
        "number",
        "contact_number",
        "loanNumber",
        "file_id",
        "loanId",
        "createdAt",
        "amount",
        "to_number",
        "phone_number",
        "note",
    ] {
        for value in ["+15550002222", "5550002222"] {
            let (_, phones) = reachable_values(&serde_json::json!({ key: value }));
            assert_eq!(phones, vec![value], "{key}: {value}");
        }
    }
}

#[test]
fn a_dialing_link_is_read_as_its_number() {
    for (value, number) in [
        ("tel:+15550002222", "+15550002222"),
        ("TEL: +1 555 000 2222", "+1 555 000 2222"),
        ("sms:5550002222", "5550002222"),
        ("smsto:+15550002222", "+15550002222"),
    ] {
        let (_, phones) = reachable_values(&serde_json::json!({ "link": value }));
        assert_eq!(phones, vec![number], "{value}");
    }
    let (_, phones) = reachable_values(&serde_json::json!({ "link": "telephone 5550002222" }));
    assert!(phones.is_empty());
}

#[test]
fn a_number_key_takes_one_lock_however_it_is_written() {
    use serde_json::json;

    use super::crm::key_text;
    for same in [json!(12), json!(12.0), json!("12"), json!(" 12.0 ")] {
        assert_eq!(key_text(&same), "12", "{same}");
    }
    // Text keys stay as they are, trimmed.
    assert_eq!(key_text(&json!(" LN-000123 ")), "LN-000123");
    assert_ne!(key_text(&json!("LN-9")), key_text(&json!("LN-90")));
}
