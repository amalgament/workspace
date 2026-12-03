use super::*;

fn candidate(name: &str, tables: &[&str]) -> Candidate {
    Candidate {
        id: format!("db-{name}"),
        name: name.to_owned(),
        tables: tables
            .iter()
            .map(|table| (format!("t-{table}"), (*table).to_owned()))
            .collect(),
    }
}

fn workspace() -> Vec<Candidate> {
    vec![
        candidate("Product", &["Tickets", "Roadmap"]),
        candidate("Loan Pipeline", &["Loans", "Borrowers"]),
        candidate("Closings 2026", &["Closed loans"]),
    ]
}

#[test]
fn a_database_name_matches_with_its_ids_and_next_step() {
    let results = matching(workspace(), "loan pipe", SearchMatchType::Partial);

    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert_eq!(result.database_id, "db-Loan Pipeline");
    assert_eq!(
        result.tables,
        vec![
            DatabaseTableResult {
                table_id: "t-Loans".into(),
                name: "Loans".into()
            },
            DatabaseTableResult {
                table_id: "t-Borrowers".into(),
                name: "Borrowers".into()
            },
        ]
    );
    assert!(result.matched_tables.is_empty());
    assert!(result.next.contains("DescribeDatabase"));
}

/// The Tickets table lives in a database named Product: searching the
/// table's name finds the database and says which table matched.
#[test]
fn a_table_name_finds_its_database() {
    let results = matching(workspace(), "\"tickets\"", SearchMatchType::Partial);

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].name, "Product");
    assert_eq!(results[0].matched_tables, vec!["Tickets".to_owned()]);
}

#[test]
fn partial_matches_prefixes_and_exact_whole_words() {
    let partial = matching(workspace(), "loan", SearchMatchType::Partial);
    assert_eq!(
        partial.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
        vec!["Loan Pipeline", "Closings 2026"]
    );

    let exact = matching(workspace(), "loan", SearchMatchType::Exact);
    assert_eq!(
        exact.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
        vec!["Loan Pipeline"]
    );
}

#[test]
fn no_terms_or_no_match_finds_nothing() {
    assert!(matching(workspace(), "  ", SearchMatchType::Partial).is_empty());
    assert!(matching(workspace(), "payroll", SearchMatchType::Partial).is_empty());
}

#[test]
fn results_are_capped() {
    let many = (0..30)
        .map(|n| candidate(&format!("Leads {n}"), &[]))
        .collect();
    assert_eq!(
        matching(many, "leads", SearchMatchType::Partial).len(),
        DATABASE_RESULTS
    );
}
