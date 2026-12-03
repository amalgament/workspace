use super::super::sdk_documentation;
use super::*;

const TASKS: &str = "## tasks
Tasks.
Read any symbol below, or one a reference names, with ReadCodeDocs.

### TaskNamespace (`macro.tasks`)
- `TaskNamespace.create`: create(options: CreateTaskOptions): Promise<Task> — Create a task.
- `TaskNamespace.list`: list(options?): Promise<Task[]> — List tasks.
- `TaskNamespace.get`: get(id): Promise<Task> — Read one task.

### Task
Fields: id, name, dueDate
- `Task.update`: update(options): Promise<Task> — Change a task's name, status or due date.
- `Task.delete`: delete(): Promise<void> — Move the task to the trash.
";

const DATABASES: &str = "## databases
### DatabaseNamespace (`macro.databases`)
- `DatabaseNamespace.create`: create(options): Promise<Database> — Create a database.
- `DatabaseNamespace.query`: query(databaseId, sql): Promise<Rows> — Run SQL on a database.
";

#[test]
fn a_task_to_create_picks_the_create_method() {
    let picked = likely_methods(
        "create a task named Call Bob due next Tuesday",
        &[TASKS, DATABASES],
    );
    assert_eq!(picked.first(), Some(&"TaskNamespace.create"), "{picked:?}");
    assert!(!picked.contains(&"DatabaseNamespace.create"), "{picked:?}");
}

#[test]
fn everyday_verbs_mean_method_verbs() {
    assert_eq!(
        likely_methods("make a new task", &[TASKS]).first(),
        Some(&"TaskNamespace.create")
    );
    assert_eq!(
        likely_methods("move the task's due date to Friday", &[TASKS]).first(),
        Some(&"Task.update")
    );
    assert_eq!(
        likely_methods(
            "how many loans in the database close this month",
            &[TASKS, DATABASES]
        )
        .first(),
        Some(&"DatabaseNamespace.query")
    );
}

#[test]
fn a_verb_alone_or_unrelated_words_pick_nothing() {
    assert!(likely_methods("create something", &[TASKS]).is_empty());
    assert!(likely_methods("what is the weather", &[TASKS, DATABASES]).is_empty());
}

#[test]
fn at_most_a_few_methods_come_back() {
    assert!(likely_methods("tasks task tasks", &[TASKS]).len() <= METHODS);
}

#[test]
fn option_types_are_read_from_backticks() {
    let reference = "create(options: `CreateTaskOptions`): Promise<`Task`>. See `TaskStatus` and `CreateTaskOptions`.";
    assert_eq!(option_types(reference), vec!["CreateTaskOptions"]);
}

#[test]
fn words_split_camel_case_and_punctuation() {
    assert_eq!(
        words("TaskNamespace.createFromTemplate(due-date)"),
        vec![
            "task",
            "namespace",
            "create",
            "from",
            "template",
            "due",
            "date"
        ]
    );
}

/// On the real SDK: a task the failing session ran gets the method it needs
/// with its full reference, within the budget.
#[test]
fn the_real_catalog_gives_a_task_create_its_reference() {
    let indexes: Vec<&str> = sdk_documentation()
        .iter()
        .filter_map(|doc| doc.index.as_deref())
        .collect();
    let references = task_references(
        "create a task named Call the lender due next Tuesday",
        &indexes,
    );

    let first = references.first().expect("a reference for creating a task");
    assert!(
        first.symbol.ends_with(".create") && first.symbol.contains("Task"),
        "{:?}",
        references.iter().map(|r| &r.symbol).collect::<Vec<_>>()
    );
    let bytes: usize = references.iter().map(|r| r.reference.len()).sum();
    assert!(
        references.len() == 1 || bytes <= REFERENCE_BYTES,
        "{bytes} bytes"
    );
}
