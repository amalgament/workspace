use super::*;
use crate::domain::models::Stopped;

#[test]
fn a_stopped_search_tells_why_in_words_and_never_a_cost() {
    let list = ProspectList {
        id: ListId(Uuid::from_u128(1)),
        team_id: Uuid::from_u128(2),
        name: "Denver dentists".into(),
        kind: ListKind::Companies,
        database_id: Uuid::from_u128(3),
        rows: 40,
        recipe: Recipe::LocalBusinesses {
            query: LocalQuery {
                search: "dentists".into(),
                country: None,
            },
        },
        created_at: DateTime::UNIX_EPOCH,
        refreshed_at: DateTime::UNIX_EPOCH,
    };
    let result = SearchResult::from(RunReport {
        run_id: Uuid::from_u128(4),
        list,
        added: 40,
        duplicates: 2,
        calls: 3,
        stopped: Some(Stopped::DayLimit),
    });
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(json["added"], 40);
    assert_eq!(json["list"]["rows"], 40);
    assert!(
        json["note"]
            .as_str()
            .unwrap()
            .contains("daily research limit")
    );
    let text = json.to_string();
    for forbidden in ["credit", "$", "cost", "calls"] {
        assert!(
            !text.to_lowercase().contains(forbidden),
            "{forbidden} in {text}"
        );
    }
}
