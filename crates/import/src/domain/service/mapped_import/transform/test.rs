use serde_json::json;

use super::*;
use crate::domain::models::mapped::{FieldMapping, MappedTarget, ParentLink};

/// Values are read as their mapped type; ones that do not fit are left out
/// rather than failing the record.
#[test]
fn reads_values_as_their_types() {
    let date = read(&json!("2026-03-04"), FieldType::Date);
    assert_eq!(
        date,
        Some(Typed::Date(
            Utc.with_ymd_and_hms(2026, 3, 4, 0, 0, 0).unwrap()
        ))
    );
    assert_eq!(
        read(&json!(1_700_000_000_000_i64), FieldType::Date),
        Some(Typed::Date(
            Utc.timestamp_millis_opt(1_700_000_000_000).unwrap()
        ))
    );
    assert_eq!(
        read(&json!("1,250.5"), FieldType::Number),
        Some(Typed::Number(1250.5))
    );
    assert_eq!(read(&json!("abc"), FieldType::Number), None);
    assert_eq!(
        read(&json!("Yes"), FieldType::Boolean),
        Some(Typed::Boolean(true))
    );
    assert_eq!(read(&json!("ftp://x.example"), FieldType::Url), None);
    assert_eq!(
        read(&json!("Ana@Example.com"), FieldType::Email),
        Some(Typed::Email("ana@example.com".into()))
    );
    assert_eq!(read(&json!("not an email"), FieldType::Email), None);
    assert_eq!(
        read(&json!(["a", "b", null]), FieldType::Text),
        Some(Typed::Text("a, b".into()))
    );
}

/// A record reads its key, nested values and parent key; without a key it
/// fails with the reason.
#[test]
fn transforms_a_record() {
    let mapping = ResourceMapping {
        tool: "APP_LIST_PEOPLE".into(),
        label: "People".into(),
        target: MappedTarget::Contact,
        key: "id".into(),
        fields: vec![
            FieldMapping {
                source: "properties.name".into(),
                target: "name".into(),
                field_type: FieldType::Text,
            },
            FieldMapping {
                source: "properties.email".into(),
                target: "email".into(),
                field_type: FieldType::Email,
            },
        ],
        parent: Some(ParentLink {
            field: "company.id".into(),
            tool: "APP_LIST_COMPANIES".into(),
        }),
        table_name: None,
    };
    let record = json!({
        "id": 42,
        "properties": { "name": "Ana", "email": "bad" },
        "company": { "id": "c1" },
    });
    let transformed = transform(&mapping, &record).unwrap();
    assert_eq!(transformed.key, "42");
    assert_eq!(transformed.text("name").as_deref(), Some("Ana"));
    assert_eq!(transformed.get("email"), None);
    assert_eq!(transformed.parent_key.as_deref(), Some("c1"));
    assert_eq!(
        transform(&mapping, &json!({ "properties": {} })),
        Err("a record has no `id`".to_owned())
    );
}

/// A key too long for the ledger's index keeps a readable start and a
/// digest of the whole, so two long keys sharing a start stay apart.
#[test]
fn long_keys_are_bounded_and_distinct() {
    let long = "k".repeat(3_000);
    let other = format!("{}x", "k".repeat(2_999));
    let short = record_key(&json!({ "id": "abc" }), "id").unwrap();
    let first = record_key(&json!({ "id": long }), "id").unwrap();
    let second = record_key(&json!({ "id": other }), "id").unwrap();

    assert_eq!(short, "abc");
    assert!(first.len() <= MAX_KEY_BYTES);
    assert!(first.starts_with(&"k".repeat(64)));
    assert_ne!(first, second);
    assert_eq!(
        first,
        record_key(&json!({ "id": "k".repeat(3_000) }), "id").unwrap()
    );
}
