//! Widget validation before anything is stored.

use uuid::uuid;
use workspace_query::{ListSort, QueryFilters, QueryKind, QuerySpec, RecordSource};

use super::*;
use crate::domain::models::WidgetDisplay;

fn widget(id: Uuid, query: QueryKind) -> Widget {
    Widget {
        id,
        title: "  Tasks  ".to_owned(),
        query: QuerySpec {
            source: RecordSource::Tasks,
            filters: QueryFilters::default(),
            query,
        },
        display: WidgetDisplay::Number,
    }
}

#[test]
fn widgets_keep_their_order_with_trimmed_titles() {
    let first = uuid!("0b000000-0000-0000-0000-000000000001");
    let second = uuid!("0b000000-0000-0000-0000-000000000002");

    let checked = check_widgets(vec![
        widget(second, QueryKind::Count),
        widget(first, QueryKind::Count),
    ])
    .unwrap();

    let ids: Vec<Uuid> = checked.iter().map(|widget| widget.id).collect();
    assert_eq!(ids, vec![second, first]);
    assert_eq!(checked[0].title, "Tasks");
}

#[test]
fn a_repeated_widget_id_or_an_invalid_query_is_refused() {
    let id = uuid!("0b000000-0000-0000-0000-000000000001");
    let list = QueryKind::List {
        limit: 0,
        sort: ListSort::RecentlyUpdated,
    };

    assert!(matches!(
        check_widgets(vec![
            widget(id, QueryKind::Count),
            widget(id, QueryKind::Count)
        ]),
        Err(DashboardError::Invalid(_))
    ));
    assert!(matches!(
        check_widgets(vec![widget(id, list)]),
        Err(DashboardError::InvalidWidget { .. })
    ));
}
