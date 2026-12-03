use super::*;

#[test]
fn nothing_deferred_omits_the_section() {
    assert_eq!(render(&[]), None);
}

#[test]
fn lists_each_tool_by_name_only() {
    let section = render(&[
        (
            "EditPresentation",
            "Edit a PowerPoint (.pptx) presentation: an ordered batch of operations. \
             To make a new deck from an existing one, pass saveAs.",
        ),
        ("ListReminders", "List the user's reminders"),
    ])
    .unwrap();

    assert_eq!(
        section,
        "# More Amalgament Tools\n\
         These tools are available too, but their parameters are not loaded yet. \
         To use one, call `LoadTools` with its exact name (load several at once if \
         the task needs them), then call it on your next step. When no name fits \
         the job, `SearchTools` finds tools by what they do. Once you have called \
         a tool, it stays loaded for the rest of the conversation.\n\
         EditPresentation, ListReminders\n"
    );
}

#[test]
fn a_host_that_defers_the_database_tool_is_told_to_load_it_for_tables() {
    let deferring = render(&[("QueryDatabase", "Create databases and tables. More.")]).unwrap();
    assert!(deferring.ends_with(
        "QueryDatabase\n\
         A request to create a table, list, tracker, log or roster of records needs \
         `QueryDatabase`: load it with `LoadTools` first.\n"
    ));

    let without = render(&[("ListReminders", "List the user's reminders")]).unwrap();
    assert!(!without.contains("QueryDatabase"));
}
