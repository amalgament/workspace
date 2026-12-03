use chrono::TimeZone;

use super::*;

fn at(minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, 9, minute, 0).unwrap()
}

fn row(id: u128, minute: u32) -> DueRow {
    DueRow {
        row: Uuid::from_u128(id),
        at: at(minute),
    }
}

#[test]
fn a_window_hands_out_the_rows_due_since_the_boundary_by_date_then_id() {
    let after = DueBoundary::through(at(10));
    let window = due_window(
        after,
        at(30),
        vec![row(3, 20), row(1, 25), row(2, 20), row(9, 5), row(7, 33)],
    );

    // Row 9 was due before the boundary; row 7 isn't due yet.
    assert_eq!(
        window.rows,
        vec![Uuid::from_u128(2), Uuid::from_u128(3), Uuid::from_u128(1)]
    );
    assert_eq!(window.more_rows, 0);
    assert_eq!(window.through, DueBoundary::through(at(30)));
    // The next row is due sooner than the recheck.
    assert_eq!(window.next_run_at, at(33));
}

#[test]
fn a_quiet_window_looks_again_after_the_recheck() {
    let window = due_window(DueBoundary::through(at(0)), at(30), vec![row(1, 59)]);

    assert_eq!(window.rows, Vec::<Uuid>::new());
    assert_eq!(window.through, DueBoundary::through(at(30)));
    assert_eq!(window.next_run_at, at(30) + RECHECK_AFTER);
}

#[test]
fn past_the_cap_the_window_ends_at_the_last_row_handed_out_and_runs_again() {
    // 130 rows due at the same minute: a tie broken by row id.
    let rows: Vec<DueRow> = (1..=130).map(|id| row(id, 20)).collect();

    let first = due_window(DueBoundary::through(at(10)), at(30), rows.clone());

    assert_eq!(first.rows.len(), MAX_ROW_IDS_PER_RUN);
    assert_eq!(first.rows.first(), Some(&Uuid::from_u128(1)));
    assert_eq!(first.rows.last(), Some(&Uuid::from_u128(100)));
    assert_eq!(first.more_rows, 30);
    assert_eq!(
        first.through,
        DueBoundary {
            at: at(20),
            row: Uuid::from_u128(100),
        }
    );
    assert_eq!(first.next_run_at, at(30));

    // The next run starts right after the 100th row, on the same minute.
    let second = due_window(first.through, at(30), rows);
    assert_eq!(second.rows.first(), Some(&Uuid::from_u128(101)));
    assert_eq!(second.rows.len(), 30);
    assert_eq!(second.more_rows, 0);
    assert_eq!(second.through, DueBoundary::through(at(30)));
}

#[test]
fn a_window_already_handed_out_hands_out_nothing_again() {
    let rows = vec![row(1, 20), row(2, 25)];
    let first = due_window(DueBoundary::through(at(10)), at(30), rows.clone());

    // A retry from the stored boundary, with the clock moved on.
    let again = due_window(first.through, at(31), rows);

    assert_eq!(first.rows.len(), 2);
    assert_eq!(again.rows, Vec::<Uuid>::new());
}

#[test]
fn a_row_moved_later_fires_again_once_its_new_date_arrives() {
    let first = due_window(DueBoundary::through(at(10)), at(30), vec![row(1, 20)]);

    // Moved to 9:40 after it fired at 9:20.
    let moved = due_window(first.through, at(41), vec![row(1, 40)]);

    assert_eq!(moved.rows, vec![Uuid::from_u128(1)]);
}

#[test]
fn a_date_column_trigger_reads_its_wire_shape() {
    let trigger: DateColumnTrigger = serde_json::from_value(serde_json::json!({
        "database_id": "01900000-0000-7000-8000-0000000000d1",
        "table_id": "01900000-0000-7000-8000-0000000000d2",
        "column": "01900000-0000-7000-8000-0000000000d3",
        "when": {
            "conjunction": "and",
            "conditions": [{
                "kind": "condition",
                "column": "01900000-0000-7000-8000-0000000000d4",
                "test": {
                    "kind": "options",
                    "operator": "isAnyOf",
                    "options": ["01900000-0000-7000-8000-0000000000d5"],
                },
            }],
        },
    }))
    .unwrap();

    assert!(trigger.when.is_some());
    assert_eq!(
        serde_json::from_value::<DateColumnTrigger>(serde_json::to_value(&trigger).unwrap())
            .unwrap(),
        trigger
    );
}
