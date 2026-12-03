use std::collections::BTreeSet;

use uuid::Uuid;
use workspace_apps::domain::models::{AppActionFixedCell, AppActionInput};

use super::*;
use crate::domain::policy::{AiAccess, Audience, InsertGrant};

const DB: Uuid = Uuid::from_u128(0xd1);
const TABLE: Uuid = Uuid::from_u128(0xd2);
const NAME: Uuid = Uuid::from_u128(0xc1);
const EMAIL: Uuid = Uuid::from_u128(0xc2);
const SOURCE: Uuid = Uuid::from_u128(0xc3);

fn policy(columns: &[Uuid]) -> PublicationPolicy {
    PublicationPolicy {
        audience: Audience::Public,
        queries: BTreeSet::new(),
        inserts: vec![InsertGrant {
            database_id: DB,
            table_id: TABLE,
            columns: columns.iter().map(Uuid::to_string).collect(),
        }],
        ai: AiAccess::Off,
    }
}

fn input(name: &str, column: Uuid) -> AppActionInput {
    AppActionInput {
        name: name.to_owned(),
        column_id: Some(column),
        field: None,
        required: true,
        description: String::new(),
    }
}

fn contact_form(fixed: serde_json::Value) -> AppAction {
    AppAction {
        name: "sendMessage".to_owned(),
        label: "Send".to_owned(),
        description: String::new(),
        kind: AppActionKind::AddRow,
        database_id: Some(DB),
        table_id: Some(TABLE),
        inputs: vec![input("name", NAME), input("email", EMAIL)],
        fixed: vec![AppActionFixedCell {
            column_id: Some(SOURCE),
            field: None,
            value: fixed,
        }],
    }
}

#[test]
fn a_row_add_to_granted_columns_runs_for_visitors() {
    let actions = [contact_form(serde_json::json!("Website"))];
    let granted = policy(&[NAME, EMAIL, SOURCE]);
    assert!(visitor_action(&actions, &granted, "sendMessage").is_ok());
    assert_eq!(
        visitor_action_names(&actions, &granted),
        vec!["sendMessage".to_owned()]
    );
}

#[test]
fn a_fixed_column_counts_as_one_the_action_fills() {
    let actions = [contact_form(serde_json::json!("Website"))];
    assert_eq!(
        visitor_action(&actions, &policy(&[NAME, EMAIL]), "sendMessage").err(),
        Some(ActionRefusal::ColumnNotGranted)
    );
}

#[test]
fn an_action_that_writes_the_viewer_is_not_for_visitors() {
    let actions = [contact_form(serde_json::json!({ "viewer": "name" }))];
    assert_eq!(
        visitor_action(&actions, &policy(&[NAME, EMAIL, SOURCE]), "sendMessage").err(),
        Some(ActionRefusal::WritesViewer)
    );
}

#[test]
fn updates_other_tables_and_unknown_names_are_not_available() {
    let granted = policy(&[NAME, EMAIL, SOURCE]);
    let update = AppAction {
        kind: AppActionKind::UpdateRow,
        ..contact_form(serde_json::json!("Website"))
    };
    assert_eq!(
        visitor_action(std::slice::from_ref(&update), &granted, "sendMessage").err(),
        Some(ActionRefusal::NotAnAdd)
    );
    let elsewhere = AppAction {
        table_id: Some(Uuid::from_u128(0xee)),
        ..contact_form(serde_json::json!("Website"))
    };
    assert_eq!(
        visitor_action(std::slice::from_ref(&elsewhere), &granted, "sendMessage").err(),
        Some(ActionRefusal::TableNotGranted)
    );
    assert_eq!(
        visitor_action(&[], &granted, "sendMessage").err(),
        Some(ActionRefusal::NotDeclared)
    );
}
