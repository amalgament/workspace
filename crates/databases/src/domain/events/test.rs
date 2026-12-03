use super::*;

#[test]
fn table_change_names_each_row_by_how_it_changed() {
    let added = RowId::new();
    let changed = RowId::new();
    let removed = RowId::new();
    let change = TableVersionChange::with_rows(
        TableId::new(),
        TableVersion(4),
        &[
            (added, RowChangeKind::Insert),
            (changed, RowChangeKind::Update),
            (removed, RowChangeKind::Delete),
        ],
    );

    assert_eq!(
        change.rows,
        vec![
            ChangedRow {
                row_id: added,
                kind: ChangedRowKind::Added,
            },
            ChangedRow {
                row_id: changed,
                kind: ChangedRowKind::Changed,
            },
            ChangedRow {
                row_id: removed,
                kind: ChangedRowKind::Removed,
            },
        ]
    );
    assert_eq!(change.more_rows, 0);
}

#[test]
fn table_change_lists_at_most_a_hundred_rows_and_counts_the_rest() {
    let touched: Vec<(RowId, RowChangeKind)> = (0..130)
        .map(|_| (RowId::new(), RowChangeKind::Insert))
        .collect();

    let change = TableVersionChange::with_rows(TableId::new(), TableVersion(9), &touched);

    assert_eq!(change.rows.len(), 100);
    assert_eq!(change.rows[99].row_id, touched[99].0);
    assert_eq!(change.more_rows, 30);
}

#[test]
fn table_change_from_an_older_producer_has_no_rows() {
    let table_id = TableId::new();
    let decoded: TableVersionChange = serde_json::from_value(serde_json::json!({
        "table_id": table_id,
        "version": 3,
    }))
    .unwrap();

    assert_eq!(decoded.rows, Vec::new());
    assert_eq!(decoded.more_rows, 0);
}

#[test]
fn changed_row_kinds_are_snake_case_on_the_wire() {
    let row_id = RowId::new();
    let json = serde_json::to_value(ChangedRow {
        row_id,
        kind: ChangedRowKind::Changed,
    })
    .unwrap();

    assert_eq!(json["kind"], "changed");
}
