use super::*;

#[test]
fn rows_become_csv_with_quoting_and_no_formulas() {
    let mut a = Prospect::default();
    a.set(Field::Name, "Smith, Jones & Co");
    a.set(Field::Website, "https://sj.com");
    a.set(Field::Location, "Denver \"Downtown\"");
    let mut b = Prospect::default();
    b.set(Field::Name, "=HYPERLINK(\"x\")");
    let csv = to_csv(ListKind::Companies, &[a, b], Some("Lead"));
    let mut lines = csv.lines();
    assert_eq!(lines.next(), Some("Name,Website,Industry,Employees,Location,Phone,Rating,LinkedIn,Stage"));
    assert_eq!(lines.next(), Some("\"Smith, Jones & Co\",https://sj.com,,,\"Denver \"\"Downtown\"\"\",,,,Lead"));
    assert_eq!(lines.next(), Some("\"'=HYPERLINK(\"\"x\"\")\",,,,,,,,Lead"));
}

#[test]
fn people_csv_leads_with_name_and_email() {
    let mut p = Prospect::default();
    p.set(Field::Name, "Jane Doe");
    p.set(Field::Email, "jane@acme.com");
    let csv = to_csv(ListKind::People, &[p], None);
    assert!(csv.starts_with("Name,Email,Title,Company,Website,LinkedIn,Location\nJane Doe,jane@acme.com,"));
}
