use super::*;
use serde_json::json;

#[test]
fn ids_read_from_strings_numbers_and_wrappers() {
    assert_eq!(id(&json!("42")).unwrap().as_str(), "42");
    assert_eq!(id(&json!(42)).unwrap().as_str(), "42");
    assert_eq!(
        id(&json!({"value": 7, "name": "Org"})).unwrap().as_str(),
        "7"
    );
    assert!(id(&json!("bad/id")).is_none());
    assert!(id(&json!(null)).is_none());
}

#[test]
fn values_read_as_text_and_empty_values_are_dropped() {
    assert_eq!(text(&json!("  Acme ")).as_deref(), Some("Acme"));
    assert_eq!(text(&json!(12.5)).as_deref(), Some("12.5"));
    assert_eq!(text(&json!(true)).as_deref(), Some("true"));
    assert_eq!(
        text(&json!([{"label": "Red"}, "Blue", null])).as_deref(),
        Some("Red, Blue")
    );
    assert_eq!(
        text(&json!({"value": "Enterprise"})).as_deref(),
        Some("Enterprise")
    );
    assert_eq!(text(&json!("")), None);
    assert_eq!(text(&json!([])), None);
    assert_eq!(text(&json!({"unknown": 1})), None);
    assert_eq!(number(&json!("1500.50")), Some(1500.5));
    assert_eq!(number(&json!({"value": 3})), Some(3.0));
    assert!(property("Tier", &json!(null)).is_none());
    assert_eq!(property("Tier", &json!("Gold")).unwrap().value, "Gold");
}
