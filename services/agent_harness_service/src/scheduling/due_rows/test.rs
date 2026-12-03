use chrono::TimeZone;
use models_databases::views::{
    Conjunction, FilterCondition, FilterGroup, FilterNode, FilterTest, SetOperator,
};
use models_databases::{DateRange, OptionId, OptionRef};
use uuid::Uuid;

use super::*;

fn at(hour: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, hour, 0, 0).unwrap()
}

fn row(id: u128) -> RowId {
    RowId::from_uuid(Uuid::from_u128(id))
}

#[test]
fn only_dated_rows_the_filter_keeps_and_due_from_the_asked_time_match() {
    let status = ColumnId::from_uuid(Uuid::from_u128(50));
    let scheduled = OptionId::from_uuid(Uuid::from_u128(60));
    let draft = OptionId::from_uuid(Uuid::from_u128(61));
    let trigger = DateColumnTrigger {
        database_id: Uuid::from_u128(1),
        table_id: Uuid::from_u128(2),
        column: Uuid::from_u128(3),
        when: Some(FilterGroup {
            conjunction: Conjunction::And,
            conditions: vec![FilterNode::Condition(FilterCondition {
                column: status,
                test: FilterTest::Options {
                    operator: SetOperator::IsAnyOf,
                    options: vec![scheduled],
                },
            })],
        }),
    };
    let dates = HashMap::from([
        (row(10), CellValue::Date(at(9))),
        // A range is due at its start.
        (
            row(11),
            CellValue::DateRange(DateRange {
                start: at(10),
                end: at(12),
            }),
        ),
        // A draft, and a row due before the asked time.
        (row(12), CellValue::Date(at(11))),
        (row(13), CellValue::Date(at(6))),
    ]);
    let statuses = HashMap::from([
        (row(10), CellValue::Options(vec![OptionRef::Id(scheduled)])),
        (row(11), CellValue::Options(vec![OptionRef::Id(scheduled)])),
        (row(12), CellValue::Options(vec![OptionRef::Id(draft)])),
        (row(13), CellValue::Options(vec![OptionRef::Id(scheduled)])),
    ]);
    let cells = HashMap::from([(status, statuses)]);

    let mut rows = matching_rows(&trigger, &dates, &cells, at(8), Tz::UTC);
    rows.sort_by_key(|row| row.at);

    assert_eq!(
        rows,
        vec![
            DueRow {
                row: Uuid::from_u128(10),
                at: at(9),
            },
            DueRow {
                row: Uuid::from_u128(11),
                at: at(10),
            },
        ]
    );
}

#[test]
fn a_whole_day_is_due_at_midnight_where_its_owner_keeps_time() {
    let trigger = DateColumnTrigger {
        database_id: Uuid::from_u128(1),
        table_id: Uuid::from_u128(2),
        column: Uuid::from_u128(3),
        when: None,
    };
    // 5 December as the grid stores a whole day, and a timed 5 December.
    let day = Utc.with_ymd_and_hms(2026, 12, 5, 0, 0, 0).unwrap();
    let timed = Utc.with_ymd_and_hms(2026, 12, 5, 16, 30, 0).unwrap();
    let dates = HashMap::from([
        (row(20), CellValue::Date(day)),
        (row(21), CellValue::Date(timed)),
    ]);
    let denver = chrono_tz::America::Denver;

    let mut rows = matching_rows(&trigger, &dates, &HashMap::new(), at(0), denver);
    rows.sort_by_key(|row| row.row);

    // Midnight in Denver is 07:00 UTC in winter, not 5pm the day before.
    assert_eq!(
        rows,
        vec![
            DueRow {
                row: Uuid::from_u128(20),
                at: Utc.with_ymd_and_hms(2026, 12, 5, 7, 0, 0).unwrap(),
            },
            DueRow {
                row: Uuid::from_u128(21),
                at: timed,
            },
        ]
    );
    // Unknown zone: UTC, as stored.
    let utc = matching_rows(&trigger, &dates, &HashMap::new(), at(0), Tz::UTC);
    assert!(utc.iter().any(|row| row.at == day));
}
