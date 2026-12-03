use std::collections::BTreeSet;

use uuid::Uuid;
use workspace_apps::domain::models::{AppActionInput, AppActionKind};
use workspace_query::{QueryFilters, QueryKind, QuerySpec, RecordSource};

use super::*;
use crate::domain::policy::{AiAccess, Audience, InsertGrant};

const DB: Uuid = Uuid::from_u128(0xd1);
const TABLE: Uuid = Uuid::from_u128(0xd2);
const NAME: Uuid = Uuid::from_u128(0xc1);

fn named(name: &str) -> NamedQuery {
    NamedQuery {
        name: name.to_owned(),
        query: QuerySpec {
            source: RecordSource::DatabaseRows {
                table_id: uuid::Uuid::nil(),
            },
            filters: QueryFilters::default(),
            query: QueryKind::Count,
        },
    }
}

fn policy(queries: &[&str], columns: &[Uuid]) -> PublicationPolicy {
    PublicationPolicy {
        audience: Audience::Public,
        queries: queries.iter().map(|query| (*query).to_owned()).collect::<BTreeSet<_>>(),
        inserts: vec![InsertGrant {
            database_id: DB,
            table_id: TABLE,
            columns: columns.iter().map(Uuid::to_string).collect(),
        }],
        ai: AiAccess::Off,
    }
}

fn add(name: &str) -> AppAction {
    AppAction {
        name: name.to_owned(),
        label: String::new(),
        description: String::new(),
        kind: AppActionKind::AddRow,
        database_id: Some(DB),
        table_id: Some(TABLE),
        inputs: vec![AppActionInput {
            name: "name".to_owned(),
            column_id: Some(NAME),
            field: None,
            required: true,
            description: String::new(),
        }],
        fixed: Vec::new(),
    }
}

#[test]
fn a_guestbook_that_reloads_with_read_rows_is_flagged() {
    let js = "async function load() { const { rows } = await workspace.readRows({ databaseId: DB, \
              sql: 'SELECT Name FROM Entries' }); }\n\
              form.addEventListener('submit', async () => { await workspace.addRow(row); load(); });";
    let gaps = visitor_gaps(js, &[], &[], &policy(&[], &[]));
    assert_eq!(gaps.calls, vec![UnavailableCall::ReadRows]);
    assert!(gaps.queries_not_chosen.is_empty());
}

#[test]
fn only_whole_names_count() {
    // `printLabel` and `downloads` are not `print` or `download`.
    let js = "const downloads = 0; function printLabel() {} workspace.print({ title, html, css });";
    let gaps = visitor_gaps(js, &[], &[], &policy(&[], &[]));
    assert_eq!(gaps.calls, vec![UnavailableCall::Print]);
}

#[test]
fn a_query_the_code_runs_but_the_owner_did_not_choose_is_flagged() {
    let js = "await workspace.runQuery('listings'); await workspace.runQuery(\"openings\");";
    let named = [named("listings"), named("openings"), named("staff")];
    let gaps = visitor_gaps(js, &named, &[], &policy(&["listings"], &[]));
    assert!(gaps.calls.is_empty());
    assert_eq!(gaps.queries_not_chosen, vec!["openings".to_owned()]);
}

#[test]
fn an_action_the_code_runs_is_flagged_only_when_visitors_cannot_run_it() {
    let js = "await workspace.runAction('sendMessage', { name });";
    let actions = [add("sendMessage"), add("unused")];
    let granted = visitor_gaps(js, &[], &actions, &policy(&[], &[NAME]));
    assert!(granted.is_empty(), "{granted:?}");

    let ungranted = visitor_gaps(js, &[], &actions, &policy(&[], &[]));
    assert_eq!(
        ungranted.actions_not_available,
        vec![ActionGap {
            name: "sendMessage".to_owned(),
            refusal: ActionRefusal::ColumnNotGranted,
        }]
    );
}

#[test]
fn code_that_uses_only_what_visitors_get_has_no_gaps() {
    let js = "const v = await workspace.runQuery('listings'); await workspace.addRow(row); \
              workspace.toast('Thanks');";
    let gaps = visitor_gaps(js, &[named("listings")], &[], &policy(&["listings"], &[]));
    assert!(gaps.is_empty());
}

#[test]
fn each_gap_names_the_handler_or_function_it_is_in() {
    let js = "const form = document.getElementById('contact');\n\
              async function loadEntries() {\n\
                const { rows } = await workspace.readRows({ databaseId: DB, sql: 'SELECT 1' });\n\
              }\n\
              form.addEventListener('submit', async (event) => {\n\
                event.preventDefault();\n\
                await workspace.runAction('sendMessage', { name: form.name.value });\n\
                loadEntries();\n\
              });\n\
              const total = (a + b);\n\
              document.querySelector('#print').addEventListener('click', () => { workspace.print({}); });\n\
              workspace.copyText('top level');";
    let gaps = visitor_gaps(js, &[], &[add("sendMessage")], &policy(&[], &[]));
    let sites = |call: &str| {
        gaps.uses
            .iter()
            .find(|used| used.call == call)
            .map(|used| used.sites.clone())
            .unwrap_or_default()
    };
    assert_eq!(sites("workspace.readRows"), vec!["function loadEntries".to_owned()]);
    assert_eq!(
        sites("workspace.runAction('sendMessage')"),
        vec!["the submit handler on form".to_owned()]
    );
    assert_eq!(
        sites("workspace.print"),
        vec!["the click handler on document.querySelector('#print')".to_owned()]
    );
    assert!(sites("workspace.copyText").is_empty());
}
