use super::statement_deletes;

#[test]
fn deleting_statements_delete() {
    for sql in [
        "DELETE FROM Leads WHERE Name = 'Pat'",
        "delete from \"Loan Test\"",
        "DROP TABLE Leads",
        "ALTER TABLE Leads DROP COLUMN Notes",
        "TRUNCATE Leads",
    ] {
        assert!(statement_deletes(sql), "{sql}");
    }
}

#[test]
fn a_deleting_word_inside_a_literal_or_a_quoted_name_is_not_a_delete() {
    for sql in [
        "UPDATE Leads SET Status = 'Closed' WHERE Name = 'TEST delete me'",
        "UPDATE Leads SET \"Drop-off Date\" = '2026-11-03' WHERE Name = 'Pat'",
        "UPDATE Leads SET Notes = 'truncate later' WHERE \"Delete\" = true",
        "SELECT * FROM Leads WHERE Notes LIKE '%drop%'",
        "INSERT INTO Leads (Name) VALUES ('Remove me; DROP TABLE Leads')",
        "UPDATE Leads SET Notes = NULL WHERE Name = 'Pat'",
    ] {
        assert!(!statement_deletes(sql), "{sql}");
    }
}

#[test]
fn a_statement_the_lexer_cannot_read_errs_towards_asking() {
    assert!(statement_deletes("DELETE FROM Leads WHERE Name = 'unterminated"));
    assert!(!statement_deletes("UPDATE Leads SET Count = Count + 1"));
}
