//! Actions are checked on save and turned into the cells their table takes.

use models_databases::{CellValue, OptionRef};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::*;
use crate::domain::models::{
    AppActionFixedCell, AppActionInput, AppViewer, TaskField, AppOption, DeclaredDatabase, SampledColumn, TableSample,
};

const DB: Uuid = Uuid::from_u128(0xdb);
const TABLE: Uuid = Uuid::from_u128(0x7ab1e);
const BORROWER: Uuid = Uuid::from_u128(0xb0);
const AMOUNT: Uuid = Uuid::from_u128(0xa0);
const STATUS: Uuid = Uuid::from_u128(0x57);
const CLOSE: Uuid = Uuid::from_u128(0xc1);

fn column(id: Uuid, name: &str, kind: &str) -> SampledColumn {
    SampledColumn {
        id,
        name: name.to_owned(),
        kind: kind.to_owned(),
        multi: false,
        options: if kind == "select" {
            vec![AppOption {
                id: Uuid::from_u128(0x09).to_string(),
                label: "Paid".to_owned(),
            }]
        } else {
            Vec::new()
        },
    }
}

fn loans() -> TableSample {
    TableSample {
        database_id: DB,
        table_id: TABLE,
        sql_name: "Loans".to_owned(),
        columns: vec![
            column(BORROWER, "Borrower", "text"),
            column(AMOUNT, "Amount", "number"),
            column(STATUS, "Status", "select"),
            column(CLOSE, "Close date", "date"),
        ],
        sample_row: None,
        error: None,
    }
}

fn input(name: &str, column_id: Uuid, required: bool) -> AppActionInput {
    AppActionInput {
        name: name.to_owned(),
        column_id: Some(column_id),
        field: None,
        required,
        description: String::new(),
    }
}

fn add_loan() -> AppAction {
    AppAction {
        name: "addLoan".to_owned(),
        label: "Add loan".to_owned(),
        description: "Adds a loan.".to_owned(),
        kind: AppActionKind::AddRow,
        database_id: Some(DB),
        table_id: Some(TABLE),
        inputs: vec![
            input("borrower", BORROWER, true),
            input("amount", AMOUNT, true),
            input("closeDate", CLOSE, false),
        ],
        fixed: Vec::new(),
    }
}

fn mark_paid() -> AppAction {
    AppAction {
        name: "markPaid".to_owned(),
        label: "Mark paid".to_owned(),
        description: String::new(),
        kind: AppActionKind::UpdateRow,
        database_id: Some(DB),
        table_id: Some(TABLE),
        inputs: Vec::new(),
        fixed: vec![AppActionFixedCell {
            column_id: Some(STATUS),
            field: None,
            value: json!("Paid"),
        }],
    }
}

fn manifest(actions: Vec<AppAction>) -> AppManifest {
    AppManifest {
        writes: vec![DeclaredDatabase {
            database_id: DB,
            table_ids: vec![TABLE],
            name: String::new(),
        }],
        actions,
        ..AppManifest::default()
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn refusal(result: Result<impl std::fmt::Debug, AppError>) -> String {
    result.expect_err("refused").to_string()
}

#[test]
fn well_formed_actions_save() {
    check_actions(&manifest(vec![add_loan(), mark_paid()]), &[]).expect("saves");
}

#[test]
fn an_action_writes_only_a_declared_table() {
    let mut action = add_loan();
    action.table_id = Some(Uuid::from_u128(0xbad));
    let message = refusal(check_actions(&manifest(vec![action]), &[]));
    assert!(message.contains("do not declare"), "{message}");
}

#[test]
fn built_in_and_repeated_names_are_refused() {
    let mut builtin = add_loan();
    builtin.name = BUILTIN_ADD_ROW.to_owned();
    assert!(refusal(check_actions(&manifest(vec![builtin]), &[])).contains("built-in"));
    assert!(
        refusal(check_actions(&manifest(vec![add_loan(), add_loan()]), &[])).contains("twice")
    );
    let mut bad = add_loan();
    bad.name = "add loan".to_owned();
    assert!(refusal(check_actions(&manifest(vec![bad]), &[])).contains("starts with a letter"));
}

#[test]
fn actions_are_not_rights() {
    let with = manifest(vec![add_loan()]);
    assert_eq!(with.rights(), manifest(Vec::new()).rights());
}

#[test]
fn plain_inputs_become_typed_cells() {
    let (cells, row) = action_cells(
        &add_loan(),
        &loans(),
        &object(json!({"borrower": "ZQ Import One", "amount": "25,000", "closeDate": "2026-12-15"})),
        &ada(),
    )
    .expect("runs");
    assert_eq!(row, None);
    assert_eq!(cells.len(), 3);
    assert_eq!(cells[0].value, CellValue::Text("ZQ Import One".to_owned()));
    assert_eq!(cells[1].value, CellValue::Number(25_000.0));
    assert!(matches!(cells[2].value, CellValue::Date(_)));
}

#[test]
fn a_missing_required_or_unknown_input_is_refused() {
    let missing = refusal(action_cells(&add_loan(), &loans(), &object(json!({"borrower": "A"})), &ada()));
    assert!(missing.contains("needs input \"amount\""), "{missing}");
    let unknown = refusal(action_cells(
        &add_loan(),
        &loans(),
        &object(json!({"borrower": "A", "amount": 1, "lender": "B"})),
        &ada(),
    ));
    assert!(unknown.contains("no input \"lender\""), "{unknown}");
}

#[test]
fn an_update_action_names_its_row_and_writes_fixed_cells() {
    let row = Uuid::from_u128(0x40);
    let (cells, named) =
        action_cells(&mark_paid(), &loans(), &object(json!({"rowId": row.to_string()})), &ada())
            .expect("runs");
    assert_eq!(named, Some(row));
    assert_eq!(
        cells[0].value,
        CellValue::Options(vec![OptionRef::Label("Paid".to_owned())])
    );
    assert!(refusal(action_cells(&mark_paid(), &loans(), &Map::new(), &ada())).contains("rowId"));
}

#[test]
fn built_in_writes_take_column_names_and_declared_tables() {
    let app = manifest(Vec::new());
    let request = object(json!({"tableId": TABLE.to_string(), "cells": {"borrower": "Acme", "Amount": 3}}));
    assert_eq!(builtin_target(&app, &request).expect("declared"), (DB, TABLE));
    let cells = builtin_cells(&loans(), &request, &ada()).expect("cells");
    assert_eq!(cells.len(), 2);
    let other = object(json!({"tableId": Uuid::from_u128(0xbad).to_string()}));
    assert!(matches!(
        builtin_target(&app, &other),
        Err(AppError::Undeclared(_))
    ));
    let typo = object(json!({"tableId": TABLE.to_string(), "cells": {"Lender": "B"}}));
    assert!(refusal(builtin_cells(&loans(), &typo, &ada())).contains("no column"));
}

#[test]
fn listing_puts_declared_actions_first_and_builtins_only_for_writers() {
    let listed_actions = listed(&manifest(vec![add_loan()]), &[], &[loans()]);
    let names: Vec<&str> = listed_actions.iter().map(|action| action.name.as_str()).collect();
    assert_eq!(names, ["addLoan", BUILTIN_ADD_ROW, BUILTIN_UPDATE_ROW]);
    assert_eq!(listed_actions[0].inputs[0].column, "Borrower");
    assert_eq!(listed_actions[0].inputs[1].kind, "number");
    assert!(listed(&AppManifest::default(), &[], &[]).is_empty());
}

const COMPANY: Uuid = Uuid::from_u128(0xc0);
const APP: Uuid = Uuid::from_u128(0xa99);

fn task_input(name: &str, field: TaskField, required: bool) -> AppActionInput {
    AppActionInput {
        name: name.to_owned(),
        column_id: None,
        field: Some(field),
        required,
        description: String::new(),
    }
}

fn follow_up() -> AppAction {
    AppAction {
        name: "followUp".to_owned(),
        label: "Create follow-up task".to_owned(),
        description: String::new(),
        kind: AppActionKind::CreateTask,
        database_id: Some(DB),
        table_id: Some(TABLE),
        inputs: vec![
            task_input("title", TaskField::Title, true),
            task_input("due", TaskField::DueDate, false),
            task_input("company", TaskField::CompanyId, false),
            task_input("row", TaskField::RowId, false),
        ],
        fixed: vec![AppActionFixedCell {
            column_id: None,
            field: Some(TaskField::Notes),
            value: json!("Call the borrower."),
        }],
    }
}

#[test]
fn a_task_action_needs_create_tasks_and_a_title() {
    let mut app = manifest(vec![follow_up()]);
    assert!(refusal(check_actions(&app, &[])).contains("createTasks"));
    app.create_tasks = true;
    check_actions(&app, &[]).expect("saves");
    let mut untitled = follow_up();
    untitled.inputs.remove(0);
    app.actions = vec![untitled];
    assert!(refusal(check_actions(&app, &[])).contains("needs a title"));
    let mut mixed = follow_up();
    mixed.inputs[1].column_id = Some(CLOSE);
    app.actions = vec![mixed];
    assert!(refusal(check_actions(&app, &[])).contains("no columnId"));
}

#[test]
fn a_task_action_writes_its_fields_and_links_what_it_is_about() {
    let row = Uuid::from_u128(0x40);
    let task = action_task(
        &follow_up(),
        APP,
        &object(json!({"title": "Follow up: ZQ Import One", "due": "2026-12-01",
                       "company": COMPANY.to_string(), "row": row.to_string()})),
    )
    .expect("task");
    assert_eq!(task.title, "Follow up: ZQ Import One");
    assert_eq!(task.due_date, chrono::NaiveDate::from_ymd_opt(2026, 12, 1));
    assert!(task.markdown.starts_with("Call the borrower.\n\nLinked: "), "{}", task.markdown);
    for needle in [
        format!("\"documentId\":\"{COMPANY}\""),
        "\"blockName\":\"company\"".to_owned(),
        format!("row {row} of"),
        format!("\"documentId\":\"{APP}\""),
    ] {
        assert!(task.markdown.contains(&needle), "{needle} in {}", task.markdown);
    }
    let late = refusal(action_task(
        &follow_up(),
        APP,
        &object(json!({"title": "x", "due": "next week"})),
    ));
    assert!(late.contains("not a day"), "{late}");
    assert!(refusal(action_task(&follow_up(), APP, &Map::new())).contains("needs input \"title\""));
}

const STYLIST: Uuid = Uuid::from_u128(0x5e);
const NOTE: Uuid = Uuid::from_u128(0x0e);

fn ada() -> AppViewer {
    AppViewer {
        user_id: "macro|ada@example.com".to_owned(),
        email: "ada@example.com".to_owned(),
        name: Some("Ada Lovelace".to_owned()),
    }
}

fn sale() -> AppAction {
    AppAction {
        name: "recordSale".to_owned(),
        label: "Record sale".to_owned(),
        description: String::new(),
        kind: AppActionKind::AddRow,
        database_id: Some(DB),
        table_id: Some(TABLE),
        inputs: vec![input("amount", AMOUNT, true)],
        fixed: vec![
            AppActionFixedCell {
                column_id: Some(STYLIST),
                field: None,
                value: json!({"viewer": "user"}),
            },
            AppActionFixedCell {
                column_id: Some(NOTE),
                field: None,
                value: json!({"viewer": "email"}),
            },
        ],
    }
}

fn sales() -> TableSample {
    let mut table = loans();
    table.columns.push(column(STYLIST, "Stylist", "entity"));
    table.columns.push(column(NOTE, "Recorded by", "text"));
    table
}

#[test]
fn the_viewer_value_stamps_the_signed_in_person_whatever_the_page_sends() {
    let (cells, _) = action_cells(&sale(), &sales(), &object(json!({"amount": 80})), &ada())
        .expect("runs");
    let stylist = cells
        .iter()
        .find(|cell| *cell.column.as_uuid() == STYLIST)
        .expect("stylist");
    assert_eq!(
        serde_json::to_value(&stylist.value).expect("json"),
        json!({"type": "entities", "value": [{"entityType": "USER", "entityId": "macro|ada@example.com"}]})
    );
    let note = cells.iter().find(|cell| *cell.column.as_uuid() == NOTE).expect("note");
    assert_eq!(note.value, CellValue::Text("ada@example.com".to_owned()));
    // The page cannot name someone else: the viewer's column takes no input.
    let forged = refusal(action_cells(
        &sale(),
        &sales(),
        &object(json!({"amount": 80, "stylist": "macro|eve@example.com"})),
        &ada(),
    ));
    assert!(forged.contains("no input \"stylist\""), "{forged}");
    let mut with_input = sale();
    with_input.inputs.push(input("stylist", STYLIST, false));
    let mut app = manifest(vec![with_input]);
    app.actions[0].database_id = Some(DB);
    assert!(refusal(check_actions(&app, &[])).contains("twice"));
}

#[test]
fn a_built_in_write_takes_the_viewer_value_too() {
    let request = object(json!({"tableId": TABLE.to_string(), "cells": {"Recorded by": {"viewer": "name"}}}));
    let cells = builtin_cells(&sales(), &request, &ada()).expect("cells");
    assert_eq!(cells[0].value, CellValue::Text("Ada Lovelace".to_owned()));
}

#[test]
fn the_viewer_in_a_text_column_reads_as_a_name_never_the_internal_id() {
    let mut fixed = sale();
    fixed.fixed[1].value = json!({"viewer": "user"});
    let unnamed = AppViewer {
        name: None,
        ..ada()
    };
    for (viewer, expected) in [(ada(), "Ada Lovelace"), (unnamed, "ada@example.com")] {
        let (cells, _) =
            action_cells(&fixed, &sales(), &object(json!({"amount": 1})), &viewer).expect("runs");
        let note = cells.iter().find(|cell| *cell.column.as_uuid() == NOTE).expect("note");
        assert_eq!(note.value, CellValue::Text(expected.to_owned()));
        assert!(!format!("{:?}", note.value).contains("macro|"));
    }
}
