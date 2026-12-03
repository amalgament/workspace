use std::collections::BTreeMap;

use databases::domain::journal::RowChangeKind;
use models_databases::{RowId, TableId, TableVersion};

use super::*;

fn stage_options() -> (ColumnId, Vec<(OptionId, String)>, OptionId, OptionId) {
    let (lead, funded) = (OptionId::new(), OptionId::new());
    (
        ColumnId::new(),
        vec![(lead, "Lead".to_owned()), (funded, "Funded".to_owned())],
        lead,
        funded,
    )
}

fn stage_cell(option: OptionId) -> CellValue {
    CellValue::Options(vec![OptionRef::Id(option)])
}

#[test]
fn a_changed_entry_carries_its_stage_only_when_the_write_touched_it() {
    let (stage, options, lead, funded) = stage_options();
    let (added, moved, edited, removed) =
        (RowId::new(), RowId::new(), RowId::new(), RowId::new());
    let other_column = ColumnId::new();
    let table = TableVersionChange::with_rows(
        TableId::new(),
        TableVersion(4),
        &[
            (added, RowChangeKind::Insert),
            (moved, RowChangeKind::Update),
            (edited, RowChangeKind::Update),
            (removed, RowChangeKind::Delete),
        ],
    );
    let touched = vec![
        VersionRow {
            row: moved,
            kind: RowChangeKind::Update,
            columns: vec![stage],
            before: BTreeMap::from([(stage, stage_cell(lead))]),
            after: BTreeMap::from([(stage, stage_cell(funded))]),
        },
        VersionRow {
            row: edited,
            kind: RowChangeKind::Update,
            columns: vec![other_column],
            before: BTreeMap::new(),
            after: BTreeMap::from([(other_column, CellValue::Number(250_000.0))]),
        },
    ];
    let pipeline = macro_uuid::generate_uuid_v7();

    let change = entry_changes(pipeline, &table, Some(&(stage, options)), &touched);

    assert_eq!(change.pipeline_id, pipeline);
    let by_row = |row: RowId| {
        change
            .rows
            .iter()
            .find(|entry| entry.row_id == row.into_uuid())
            .cloned()
    };
    assert_eq!(by_row(added).unwrap().kind, ChangedRowKind::Added);
    assert_eq!(by_row(added).unwrap().stage, None);
    assert_eq!(
        by_row(moved).unwrap().stage,
        Some((Some("Lead".to_owned()), Some("Funded".to_owned())))
    );
    // An edit of another field is no stage change.
    assert_eq!(by_row(edited).unwrap().stage, None);
    // Removed entries start nothing.
    assert!(by_row(removed).is_none());
}

#[test]
fn a_stage_emptied_or_named_by_label_reads_as_its_label() {
    let (_, options, lead, _) = stage_options();
    assert_eq!(stage_label(None, &options), None);
    assert_eq!(stage_label(Some(&CellValue::Clear), &options), None);
    assert_eq!(
        stage_label(Some(&stage_cell(lead)), &options).as_deref(),
        Some("Lead")
    );
    assert_eq!(
        stage_label(
            Some(&CellValue::Options(vec![OptionRef::Label("Won".into())])),
            &options
        )
        .as_deref(),
        Some("Won")
    );
}

#[test]
fn a_pipeline_without_a_stage_column_reports_no_stage_changes() {
    let row = RowId::new();
    let table =
        TableVersionChange::with_rows(TableId::new(), TableVersion(2), &[(row, RowChangeKind::Update)]);

    let change = entry_changes(macro_uuid::generate_uuid_v7(), &table, None, &[]);

    assert_eq!(change.rows.len(), 1);
    assert_eq!(change.rows[0].stage, None);
}
