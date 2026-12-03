use chrono::{TimeZone, Utc};
use entity_access::domain::models::AccessLevel;
use uuid::Uuid;

use super::*;

fn app(name: &str, access: AccessLevel) -> AppSummary {
    AppSummary {
        id: Uuid::now_v7(),
        name: name.to_owned(),
        owner_id: "macro|owner@example.com".to_owned(),
        access,
        created_at: Utc.with_ymd_and_hms(2026, 11, 1, 9, 0, 0).unwrap(),
        updated_at: Utc.with_ymd_and_hms(2026, 11, 2, 9, 0, 0).unwrap(),
    }
}

#[test]
fn an_app_name_matches_with_its_id_access_and_next_step() {
    let board = app("Loan board", AccessLevel::Edit);
    let apps = vec![app("Client intake", AccessLevel::Owner), board.clone()];

    let results = matching(apps, "loan", SearchMatchType::Partial);

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].app_id, board.id.to_string());
    assert_eq!(results[0].name, "Loan board");
    assert_eq!(results[0].access, AccessLevel::Edit.to_string());
    assert!(results[0].next.contains("RunAppAction"));
}

#[test]
fn exact_matching_needs_whole_words_and_every_term() {
    let apps = vec![app("Loan board", AccessLevel::View)];

    assert!(matching(apps.clone(), "loa", SearchMatchType::Exact).is_empty());
    assert!(matching(apps.clone(), "loan crm", SearchMatchType::Partial).is_empty());
    assert_eq!(matching(apps, "\"Loan\"", SearchMatchType::Exact).len(), 1);
}
