use std::collections::BTreeMap;

use serde_json::json;

use super::*;

fn samples() -> BTreeMap<String, Vec<Value>> {
    BTreeMap::from([
        (
            "APP_LIST_COMPANIES".to_owned(),
            vec![json!({ "id": "c1", "name": "Acme", "website": "https://acme.example" })],
        ),
        (
            "APP_LIST_PEOPLE".to_owned(),
            vec![
                json!({ "id": "p1", "name": "Ana", "email": "ana@acme.example", "company_id": "c1", "color": "blue" }),
            ],
        ),
    ])
}

fn good() -> Value {
    json!({
        "resources": [
            {
                "tool": "APP_LIST_COMPANIES",
                "label": "Companies",
                "target": "company",
                "key": "id",
                "fields": [
                    { "source": "name", "target": "name", "type": "text" },
                    { "source": "website", "target": "domain", "type": "url" }
                ]
            },
            {
                "tool": "APP_LIST_PEOPLE",
                "label": "People",
                "target": "contact",
                "key": "id",
                "parent": { "field": "company_id", "tool": "APP_LIST_COMPANIES" },
                "fields": [
                    { "source": "name", "target": "name", "type": "text" },
                    { "source": "email", "target": "email", "type": "email" }
                ]
            }
        ]
    })
}

#[test]
fn accepts_a_mapping_that_fits() {
    let mapping = parse_and_validate(good(), &samples()).unwrap();
    let order: Vec<&str> = in_write_order(&mapping)
        .iter()
        .map(|resource| resource.tool.as_str())
        .collect();
    assert_eq!(order, vec!["APP_LIST_COMPANIES", "APP_LIST_PEOPLE"]);
}

/// An unknown native type is refused before anything else is looked at.
#[test]
fn rejects_an_unknown_target_type() {
    let mut answer = good();
    answer["resources"][0]["target"] = json!("spaceship");
    let error = parse_and_validate(answer, &samples()).unwrap_err();
    assert!(error.contains("does not fit the native types"), "{error}");
}

/// A field the native type does not have, or a type it cannot hold, is
/// refused, naming what is wrong.
#[test]
fn rejects_unknown_fields_and_types() {
    let mut answer = good();
    answer["resources"][1]["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "source": "color", "target": "favorite_color", "type": "text" }));
    answer["resources"][0]["fields"][1]["type"] = json!("number");
    let error = parse_and_validate(answer, &samples()).unwrap_err();
    assert!(error.contains("has no field `favorite_color`"), "{error}");
    assert!(
        error.contains("`domain` cannot hold a Number value"),
        "{error}"
    );
}

/// A tool that was not one of the listings read (so possibly a write) is
/// refused, as is a path no sampled record has.
#[test]
fn rejects_unread_tools_and_missing_paths() {
    let mut answer = good();
    answer["resources"][0]["tool"] = json!("APP_DELETE_COMPANIES");
    answer["resources"][1]["key"] = json!("uuid");
    let error = parse_and_validate(answer, &samples()).unwrap_err();
    assert!(
        error.contains("APP_DELETE_COMPANIES is not one of the app's listings"),
        "{error}"
    );
    assert!(error.contains("key `uuid` is in none"), "{error}");
}

/// Required fields must be mapped, and only allowed parents linked.
#[test]
fn rejects_missing_required_fields_and_bad_parents() {
    let mut answer = good();
    answer["resources"][1]["fields"]
        .as_array_mut()
        .unwrap()
        .remove(1);
    answer["resources"][0]["parent"] = json!({ "field": "id", "tool": "APP_LIST_PEOPLE" });
    let error = parse_and_validate(answer, &samples()).unwrap_err();
    assert!(error.contains("a Contact needs `email`"), "{error}");
    assert!(
        error.contains("a Company cannot belong to a Contact"),
        "{error}"
    );
}

/// A table needs a name and exactly one title column.
#[test]
fn rejects_a_table_without_name_or_title() {
    let answer = json!({
        "resources": [{
            "tool": "APP_LIST_PEOPLE",
            "label": "People",
            "target": "table",
            "key": "id",
            "fields": [{ "source": "name", "target": "Name", "type": "text" }]
        }]
    });
    let error = parse_and_validate(answer, &samples()).unwrap_err();
    assert!(error.contains("needs a table name"), "{error}");
    assert!(error.contains("one `title` column"), "{error}");
}
