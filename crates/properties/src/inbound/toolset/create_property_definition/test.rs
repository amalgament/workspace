use ai_toolset::schema::generate_validated_input_schema;

use super::*;

fn tool(
    kind: PropertyKind,
    options: &[&str],
    scope: PropertyOwnerScope,
) -> CreatePropertyDefinition {
    CreatePropertyDefinition {
        name: "  Lead source ".to_string(),
        kind,
        options: options.iter().map(|option| option.to_string()).collect(),
        scope,
    }
}

#[test]
fn a_select_becomes_the_routes_request_with_ordered_options() {
    let request = tool(
        PropertyKind::MultiSelect,
        &["Zapier", " Website "],
        PropertyOwnerScope::Team,
    )
    .request()
    .unwrap();

    assert_eq!(request.scope, CreatePropertyScope::Team);
    assert_eq!(request.display_name, "Lead source");
    assert_eq!(
        request.data_type,
        PropertyDataType::SelectString {
            options: vec![
                SelectStringOption {
                    display_order: 0,
                    value: "Zapier".to_string(),
                },
                SelectStringOption {
                    display_order: 1,
                    value: "Website".to_string(),
                },
            ],
            multi: true,
        }
    );
}

#[test]
fn plain_kinds_take_no_options_and_selects_need_some() {
    assert_eq!(
        tool(PropertyKind::Number, &[], PropertyOwnerScope::Personal)
            .request()
            .unwrap()
            .data_type,
        PropertyDataType::Number
    );
    assert!(
        tool(PropertyKind::Text, &["a"], PropertyOwnerScope::Personal)
            .request()
            .is_err()
    );
    assert!(
        tool(PropertyKind::Select, &[], PropertyOwnerScope::Personal)
            .request()
            .is_err()
    );
}

#[test]
fn scope_defaults_to_personal() {
    let tool: CreatePropertyDefinition =
        serde_json::from_value(serde_json::json!({ "name": "Deal size", "kind": "number" }))
            .unwrap();

    assert_eq!(tool.request().unwrap().scope, CreatePropertyScope::User);
}

#[test]
fn the_schema_validates() {
    let schema = generate_validated_input_schema::<CreatePropertyDefinition>().unwrap();

    assert_eq!(schema.name, "CreatePropertyDefinition");
}
