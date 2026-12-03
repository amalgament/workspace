use std::collections::HashMap;

use chrono::{TimeZone, Utc};
use database_sql::catalog::SelectOption;
use database_sql::fold::Cell;
use database_sql::run::OutcomeKind;
use databases_sql::{ResultColumn, ResultSet, SqlOutcome, SqlStatement};
use models_databases::{DateRange, OptionId, RowId};
use serde_json::json;
use uuid::Uuid;

use super::rows;

const LEAD: Uuid = Uuid::from_u128(0x1);
const WON: Uuid = Uuid::from_u128(0x2);
const VIP: Uuid = Uuid::from_u128(0x3);

fn column(name: &str, kind: OutcomeKind, options: Vec<SelectOption>) -> ResultColumn {
    ResultColumn {
        name: name.to_owned(),
        kind,
        options,
        target: None,
        related_table: None,
    }
}

fn option(id: Uuid, label: &str) -> SelectOption {
    SelectOption {
        id: OptionId::from_uuid(id),
        label: label.to_owned(),
    }
}

fn outcome(columns: Vec<ResultColumn>, cells: Vec<Vec<Option<Cell>>>) -> SqlOutcome {
    SqlOutcome {
        table_databases: HashMap::new(),
        result: Some(ResultSet {
            source_table: None,
            columns,
            row_ids: (0..cells.len())
                .map(|index| RowId::from_uuid(Uuid::from_u128(100 + index as u128)))
                .collect(),
            rows: cells,
        }),
        changes_applied: 0,
        inserted_row_ids: Vec::new(),
        new_versions: HashMap::new(),
        read_versions: HashMap::new(),
        truncated_tables: Vec::new(),
        statement: SqlStatement::Select,
    }
}

fn stages() -> Vec<SelectOption> {
    vec![option(LEAD, "Lead"), option(WON, "Won")]
}

/// A select cell carries its option's id and label, so an app that counts
/// by label or marks the stored option in a dropdown gets it right.
#[test]
fn a_select_cell_reads_as_its_id_and_label() {
    let read = rows(outcome(
        vec![column("Stage", OutcomeKind::Select, stages())],
        vec![
            vec![Some(Cell::Options(vec![OptionId::from_uuid(WON)]))],
            vec![Some(Cell::Options(Vec::new()))],
            vec![None],
        ],
    ))
    .expect("rows");
    assert_eq!(
        read.rows[0]["Stage"],
        json!({"id": WON.to_string(), "label": "Won", "ids": [WON.to_string()], "labels": ["Won"]})
    );
    assert_eq!(read.rows[1]["Stage"], json!(null));
    assert_eq!(read.rows[2]["Stage"], json!(null));
}

#[test]
fn a_multi_select_cell_lists_every_option() {
    let read = rows(outcome(
        vec![column(
            "Tags",
            OutcomeKind::Select,
            vec![option(VIP, "VIP"), option(LEAD, "Lead")],
        )],
        vec![vec![Some(Cell::Options(vec![
            OptionId::from_uuid(VIP),
            OptionId::from_uuid(LEAD),
        ]))]],
    ))
    .expect("rows");
    assert_eq!(read.rows[0]["Tags"]["labels"], json!(["VIP", "Lead"]));
    assert_eq!(
        read.rows[0]["Tags"]["ids"],
        json!([VIP.to_string(), LEAD.to_string()])
    );
    assert_eq!(read.rows[0]["Tags"]["label"], json!("VIP"));
}

/// The read names each column's type and a select's full option list, so
/// an app can fill a dropdown with options no row holds yet.
#[test]
fn the_read_describes_its_columns_and_their_options() {
    let read = rows(outcome(
        vec![
            column("Name", OutcomeKind::Text, Vec::new()),
            column("Stage", OutcomeKind::Select, stages()),
            column("Close", OutcomeKind::Date, Vec::new()),
            column("Span", OutcomeKind::DateRange, Vec::new()),
        ],
        Vec::new(),
    ))
    .expect("rows");
    assert_eq!(read.columns, ["Name", "Stage", "Close", "Span"]);
    assert_eq!(
        serde_json::to_value(&read.column_info).expect("json"),
        json!([
            {"name": "Name", "type": "text"},
            {"name": "Stage", "type": "select", "options": [
                {"id": LEAD.to_string(), "label": "Lead"},
                {"id": WON.to_string(), "label": "Won"},
            ]},
            {"name": "Close", "type": "date"},
            {"name": "Span", "type": "dateRange"},
        ])
    );
    let wire = serde_json::to_value(&read).expect("json");
    assert!(wire.get("columnInfo").is_some(), "{wire}");
}

/// A day is stored as UTC midnight; it reads back as that calendar day, so
/// an app west of UTC never shows the day before.
#[test]
fn a_date_at_utc_midnight_reads_as_a_calendar_day() {
    let day = Utc
        .with_ymd_and_hms(2026, 11, 1, 0, 0, 0)
        .single()
        .expect("date");
    let moment = Utc
        .with_ymd_and_hms(2026, 11, 6, 9, 30, 0)
        .single()
        .expect("date");
    let read = rows(outcome(
        vec![
            column("Close", OutcomeKind::Date, Vec::new()),
            column("Span", OutcomeKind::DateRange, Vec::new()),
        ],
        vec![
            vec![
                Some(Cell::Date(day)),
                Some(Cell::DateRange(DateRange {
                    start: day,
                    end: moment,
                })),
            ],
            vec![Some(Cell::Date(moment)), None],
        ],
    ))
    .expect("rows");
    assert_eq!(read.rows[0]["Close"], json!("2026-11-01"));
    assert_eq!(
        read.rows[0]["Span"],
        json!({"start": "2026-11-01", "end": "2026-11-06T09:30:00Z"})
    );
    assert_eq!(read.rows[1]["Close"], json!("2026-11-06T09:30:00Z"));
}

#[test]
fn other_cells_read_as_their_plain_values() {
    let read = rows(outcome(
        vec![
            column("Name", OutcomeKind::Text, Vec::new()),
            column("Amount", OutcomeKind::Number, Vec::new()),
            column("Done", OutcomeKind::Boolean, Vec::new()),
        ],
        vec![vec![
            Some(Cell::Text("Acme".into())),
            Some(Cell::Number(1200.0)),
            Some(Cell::Bool(true)),
        ]],
    ))
    .expect("rows");
    assert_eq!(
        serde_json::Value::Object(read.rows[0].clone()),
        json!({"Name": "Acme", "Amount": 1200.0, "Done": true})
    );
    assert_eq!(read.row_ids, [Uuid::from_u128(100).to_string()]);
}

/// Code saved before labeled cells reads exactly what it always read: a
/// select cell as its option ids, a date as its instant.
#[test]
fn the_raw_shape_is_the_first_one() {
    let day = Utc
        .with_ymd_and_hms(2026, 11, 1, 0, 0, 0)
        .single()
        .expect("date");
    let read = rows(outcome(
        vec![
            column("Stage", OutcomeKind::Select, stages()),
            column("Close", OutcomeKind::Date, Vec::new()),
            column("Name", OutcomeKind::Text, Vec::new()),
        ],
        vec![
            vec![
                Some(Cell::Options(vec![OptionId::from_uuid(WON)])),
                Some(Cell::Date(day)),
                Some(Cell::Text("Acme".into())),
            ],
            vec![Some(Cell::Options(Vec::new())), None, None],
        ],
    ))
    .expect("rows");
    let raw = read.clone().in_shape(false).rows;
    assert_eq!(
        serde_json::Value::Object(raw[0].clone()),
        json!({"Stage": [WON.to_string()], "Close": "2026-11-01T00:00:00Z", "Name": "Acme"})
    );
    assert_eq!(
        serde_json::Value::Object(raw[1].clone()),
        json!({"Stage": [], "Close": null, "Name": null})
    );
    let labeled = read.in_shape(true).rows;
    assert_eq!(labeled[0]["Stage"]["label"], json!("Won"));
    assert_eq!(labeled[0]["Close"], json!("2026-11-01"));
}
