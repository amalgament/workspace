use super::*;

#[test]
fn names_map_to_categories() {
    assert_eq!(category_from_name("To Do"), UNSTARTED);
    assert_eq!(category_from_name("Backlog"), UNSTARTED);
    assert_eq!(category_from_name("In Progress"), STARTED);
    assert_eq!(category_from_name("Code review"), STARTED);
    assert_eq!(category_from_name("Done"), COMPLETED);
    assert_eq!(category_from_name("Completed this week"), COMPLETED);
    assert_eq!(category_from_name("Cancelled"), CANCELED);
}

#[test]
fn path_segments_are_strict() {
    assert!(path_segment("octo-org").is_ok());
    assert!(path_segment("repo.name_1").is_ok());
    assert!(path_segment("..").is_err());
    assert!(path_segment("a/b").is_err());
    assert!(path_segment("a?b").is_err());
    assert!(path_segment("").is_err());
}

#[test]
fn unreadable_objects_warn() {
    let mut inventory = Inventory::default();
    let value: Option<u32> = decode_or_warn(&mut inventory, "thing", serde_json::json!("x"));
    assert!(value.is_none());
    assert_eq!(inventory.warnings.len(), 1);
}

#[test]
fn cursors_are_encoded_and_graphql_errors_refused() {
    assert_eq!(query_value("a+b/c=&d"), "a%2Bb%2Fc%3D%26d");
    assert!(graphql_data(serde_json::json!({"errors":[{"message":"no"}]})).is_err());
    assert_eq!(
        graphql_data(serde_json::json!({"data":{"x":1}})).unwrap(),
        serde_json::json!({"x":1})
    );
}

#[test]
fn dates_normalize() {
    assert_eq!(date_from_millis("0").as_deref(), Some("1970-01-01"));
    assert_eq!(
        date_from_millis("1709251200000").as_deref(),
        Some("2024-03-01")
    );
    assert_eq!(date_from_millis("x"), None);
    assert_eq!(
        date_part("2024-05-06T10:00:00Z").as_deref(),
        Some("2024-05-06")
    );
    assert_eq!(date_part("soon"), None);
}
