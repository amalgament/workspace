use workspace_query::{QueryKind, QuerySpec, RecordSource};

use super::*;
use crate::domain::models::DataShareLevel;

fn count_tasks(name: &str) -> NamedQuery {
    NamedQuery {
        name: name.to_owned(),
        query: QuerySpec {
            source: RecordSource::Tasks,
            filters: Default::default(),
            query: QueryKind::Count,
        },
    }
}

#[test]
fn query_names_are_identifiers() {
    assert!(is_query_name("openTasks"));
    assert!(is_query_name("open_tasks_2"));
    assert!(!is_query_name(""));
    assert!(!is_query_name("2open"));
    assert!(!is_query_name("open tasks"));
    assert!(!is_query_name("open-tasks"));
    assert!(!is_query_name(&"a".repeat(65)));
}

#[test]
fn a_query_list_refuses_duplicates_and_invalid_specs() {
    assert!(check_queries(&[count_tasks("open"), count_tasks("done")]).is_ok());
    assert!(matches!(
        check_queries(&[count_tasks("open"), count_tasks("open")]),
        Err(AppError::Invalid(_))
    ));
    let too_long_list = NamedQuery {
        name: "recent".to_owned(),
        query: QuerySpec {
            source: RecordSource::Tasks,
            filters: Default::default(),
            query: QueryKind::List {
                limit: 200,
                sort: Default::default(),
            },
        },
    };
    assert!(matches!(
        check_queries(&[too_long_list]),
        Err(AppError::InvalidQuery { .. })
    ));
}

#[test]
fn a_source_part_past_the_limit_is_refused() {
    let source = AppSource {
        html: "x".repeat(MAX_SOURCE_PART_BYTES + 1),
        css: String::new(),
        js: String::new(),
    };
    assert!(matches!(check_source(&source), Err(AppError::Invalid(_))));
    assert!(check_source(&AppSource::default()).is_ok());
}

fn declared(database: Uuid, tables: &[Uuid]) -> DeclaredDatabase {
    DeclaredDatabase {
        database_id: database,
        table_ids: tables.to_vec(),
        name: String::new(),
    }
}

#[test]
fn a_manifest_names_each_database_once_with_its_tables() {
    let database = Uuid::now_v7();
    let table = Uuid::now_v7();
    let ok = AppManifest {
        reads: vec![declared(database, &[table])],
        writes: vec![declared(database, &[table])],
        ..AppManifest::default()
    };
    assert!(check_manifest_shape(&ok).is_ok());
    let twice = AppManifest {
        reads: vec![declared(database, &[table]), declared(database, &[table])],
        ..AppManifest::default()
    };
    assert!(matches!(
        check_manifest_shape(&twice),
        Err(AppError::Invalid(_))
    ));
    let no_tables = AppManifest {
        writes: vec![declared(database, &[])],
        ..AppManifest::default()
    };
    assert!(matches!(
        check_manifest_shape(&no_tables),
        Err(AppError::Invalid(_))
    ));
}

#[test]
fn a_query_reads_only_what_the_manifest_declares() {
    let table = Uuid::now_v7();
    let rows = NamedQuery {
        name: "rows".to_owned(),
        query: QuerySpec {
            source: RecordSource::DatabaseRows { table_id: table },
            filters: Default::default(),
            query: QueryKind::Count,
        },
    };
    let nothing = AppManifest::default();
    assert!(check_queries_declared(&[count_tasks("open")], &nothing).is_err());
    assert!(check_queries_declared(std::slice::from_ref(&rows), &nothing).is_err());
    let declared_both = AppManifest {
        tasks: true,
        reads: vec![declared(Uuid::now_v7(), &[table])],
        ..AppManifest::default()
    };
    assert!(check_queries_declared(&[count_tasks("open"), rows], &declared_both).is_ok());
}

#[test]
fn consent_covers_rights_not_names_or_order() {
    let (a, b, t1, t2) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    let saved = AppManifest {
        reads: vec![
            DeclaredDatabase {
                name: "Clients".to_owned(),
                ..declared(b, &[t2, t1])
            },
            declared(a, &[t1]),
        ],
        ..AppManifest::default()
    };
    let shown = AppManifest {
        reads: vec![declared(a, &[t1]), declared(b, &[t1, t2])],
        ..AppManifest::default()
    };
    assert_eq!(saved.rights(), shown.rights());
    let wider = AppManifest {
        contacts: true,
        ..shown.clone()
    };
    assert_ne!(saved.rights(), wider.rights());
}

#[test]
fn image_hosts_are_plain_public_host_names() {
    for allowed in ["images.example.com", "cdn.example.co.uk", "a-b.example.io"] {
        assert!(image_host_allowed(allowed), "{allowed}");
    }
    for refused in [
        "",
        "localhost",
        "example",
        "Images.Example.com",
        "*.example.com",
        "https://images.example.com",
        "images.example.com/path",
        "images.example.com:8443",
        "203.0.113.7",
        "-bad.example.com",
        "x.com; script-src 'unsafe-inline'",
        "console.amalgament.com",
        "amalgament.com",
        "app.macro.com",
    ] {
        assert!(!image_host_allowed(refused), "{refused}");
    }
}

#[test]
fn a_manifest_refuses_too_many_or_bad_files_and_hosts() {
    let file = |id| DeclaredFile {
        file_id: id,
        name: String::new(),
    };
    let ok = AppManifest {
        files: vec![file(Uuid::now_v7())],
        image_hosts: vec!["images.example.com".to_owned()],
        downloads: true,
        print: true,
        create_documents: true,
        clipboard: true,
        ..AppManifest::default()
    };
    assert!(check_manifest_shape(&ok).is_ok());
    let many_files = AppManifest {
        files: (0..=MAX_MANIFEST_FILES)
            .map(|_| file(Uuid::now_v7()))
            .collect(),
        ..AppManifest::default()
    };
    assert!(matches!(
        check_manifest_shape(&many_files),
        Err(AppError::Invalid(_))
    ));
    let many_hosts = AppManifest {
        image_hosts: (0..=MAX_MANIFEST_IMAGE_HOSTS)
            .map(|index| format!("i{index}.example.com"))
            .collect(),
        ..AppManifest::default()
    };
    assert!(matches!(
        check_manifest_shape(&many_hosts),
        Err(AppError::Invalid(_))
    ));
    let bad_host = AppManifest {
        image_hosts: vec!["*.example.com".to_owned()],
        ..AppManifest::default()
    };
    assert!(matches!(
        check_manifest_shape(&bad_host),
        Err(AppError::Invalid(_))
    ));
}

/// Consent covers the new rights as it covers databases: names and order
/// never count, and any new capability asks again.
#[test]
fn consent_covers_the_new_capabilities() {
    let (one, two) = (Uuid::now_v7(), Uuid::now_v7());
    let saved = AppManifest {
        files: vec![
            DeclaredFile {
                file_id: two,
                name: "Logo".to_owned(),
            },
            DeclaredFile {
                file_id: one,
                name: String::new(),
            },
        ],
        image_hosts: vec!["b.example.com".to_owned(), "a.example.com".to_owned()],
        ..AppManifest::default()
    };
    let shown = AppManifest {
        files: vec![
            DeclaredFile {
                file_id: one,
                name: String::new(),
            },
            DeclaredFile {
                file_id: two,
                name: String::new(),
            },
        ],
        image_hosts: vec!["a.example.com".to_owned(), "b.example.com".to_owned()],
        ..AppManifest::default()
    };
    assert_eq!(saved.rights(), shown.rights());
    for wider in [
        AppManifest {
            downloads: true,
            ..shown.clone()
        },
        AppManifest {
            print: true,
            ..shown.clone()
        },
        AppManifest {
            create_documents: true,
            ..shown.clone()
        },
        AppManifest {
            clipboard: true,
            ..shown.clone()
        },
        AppManifest {
            image_hosts: vec!["c.example.com".to_owned()],
            ..shown.clone()
        },
        AppManifest {
            files: vec![],
            ..shown.clone()
        },
    ] {
        assert_ne!(saved.rights(), wider.rights());
    }
}

/// A manifest saved before these capabilities existed reads with every
/// one off, so nobody is asked to consent again.
#[test]
fn an_older_manifest_has_every_new_capability_off() {
    let older: AppManifest = serde_json::from_str(r#"{"tasks":true}"#).unwrap();
    assert_eq!(
        older,
        AppManifest {
            tasks: true,
            ..AppManifest::default()
        }
    );
    assert!(older.files.is_empty() && older.image_hosts.is_empty());
    assert!(!(older.downloads || older.print || older.create_documents || older.clipboard));
    let file = Uuid::now_v7();
    let declared = AppManifest {
        files: vec![DeclaredFile {
            file_id: file,
            name: String::new(),
        }],
        ..AppManifest::default()
    };
    assert!(declared.shows_file(file));
    assert!(!declared.shows_file(Uuid::now_v7()));
}

/// A save samples each declared table once, whether the app reads it,
/// writes it or both, and never more than the cap.
#[test]
fn a_save_samples_each_declared_table_once() {
    let database = Uuid::from_u128(1);
    let deals = Uuid::from_u128(2);
    let notes = Uuid::from_u128(3);
    let declared = |table_ids: Vec<Uuid>| DeclaredDatabase {
        database_id: database,
        table_ids,
        name: String::new(),
    };
    let manifest = AppManifest {
        reads: vec![declared(vec![deals, notes])],
        writes: vec![declared(vec![deals])],
        ..AppManifest::default()
    };
    assert_eq!(
        sampled_tables(&manifest),
        [(database, deals), (database, notes)]
    );
    let many = AppManifest {
        reads: vec![declared((10..30).map(Uuid::from_u128).collect())],
        ..AppManifest::default()
    };
    assert_eq!(sampled_tables(&many).len(), MAX_SAMPLED_TABLES);
    assert!(sampled_tables(&AppManifest::default()).is_empty());
}

/// The cell shape is how the code reads, not what it reaches: a viewer's
/// consent covers a version whatever its shape.
#[test]
fn the_cell_shape_is_not_a_right() {
    use crate::domain::models::CellShape;
    let raw = AppManifest {
        tasks: true,
        ..AppManifest::default()
    };
    let labeled = AppManifest {
        cells: Some(CellShape::Labeled),
        ..raw.clone()
    };
    assert_eq!(labeled.rights(), raw.rights());
    assert!(labeled.labeled_cells() && !raw.labeled_cells());
    assert!(
        !AppManifest {
            cells: Some(CellShape::Raw),
            ..raw.clone()
        }
        .labeled_cells()
    );
    // A stored manifest from before the field reads as raw, and a raw one
    // is stored exactly as before.
    let stored: AppManifest = serde_json::from_value(serde_json::json!({"tasks": true})).unwrap();
    assert_eq!(stored, raw);
    assert!(serde_json::to_value(&raw).unwrap().get("cells").is_none());
    assert_eq!(
        serde_json::to_value(&labeled).unwrap()["cells"],
        serde_json::json!("labeled")
    );
}

#[test]
fn a_read_is_served_in_the_shape_its_code_expects() {
    let row = |shape: &str| {
        serde_json::Map::from_iter([("shape".to_owned(), serde_json::Value::from(shape))])
    };
    let read = AppRows {
        column_info: Vec::new(),
        columns: vec!["shape".to_owned()],
        row_ids: Vec::new(),
        rows: vec![row("labeled")],
        raw_rows: vec![row("raw")],
    };
    assert_eq!(read.clone().in_shape(true).rows, [row("labeled")]);
    let raw = read.in_shape(false);
    assert_eq!(raw.rows, [row("raw")]);
    assert!(raw.raw_rows.is_empty());
}

/// The team gets view on a database the app only reads and edit on one it
/// writes, each database once, and nothing the manifest does not declare.
#[test]
fn sharing_an_app_needs_view_for_reads_and_edit_for_writes() {
    let (loans, requests, both, table) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    let named = |database, name: &str| DeclaredDatabase {
        name: name.to_owned(),
        ..declared(database, &[table])
    };
    let manifest = AppManifest {
        reads: vec![named(loans, "Loans"), named(both, "Pipeline")],
        writes: vec![named(requests, "Requests"), named(both, "Pipeline")],
        tasks: true,
        ..AppManifest::default()
    };

    let needs = manifest.data_needs();

    assert_eq!(
        needs,
        vec![
            DataNeed {
                database_id: loans,
                name: "Loans".to_owned(),
                level: DataShareLevel::View,
            },
            DataNeed {
                database_id: both,
                name: "Pipeline".to_owned(),
                level: DataShareLevel::Edit,
            },
            DataNeed {
                database_id: requests,
                name: "Requests".to_owned(),
                level: DataShareLevel::Edit,
            },
        ]
    );
    assert!(AppManifest::default().data_needs().is_empty());
}

/// A team that already holds the level or more is left alone, so sharing
/// an app never lowers a grant.
#[test]
fn a_higher_team_grant_is_never_lowered() {
    assert!(!DataShareLevel::View.covered_by(None));
    assert!(DataShareLevel::View.covered_by(Some(AccessLevel::View)));
    assert!(DataShareLevel::View.covered_by(Some(AccessLevel::Edit)));
    assert!(!DataShareLevel::Edit.covered_by(Some(AccessLevel::View)));
    assert!(DataShareLevel::Edit.covered_by(Some(AccessLevel::Edit)));
    assert!(DataShareLevel::Edit.covered_by(Some(AccessLevel::Owner)));
}

/// A restore the restorer cannot run names the database the version uses
/// and what to do, instead of a bare refusal.
#[test]
fn a_restore_that_reaches_closed_data_says_which_and_what_to_do() {
    let named = AppError::DataUnavailable {
        database_id: Uuid::nil(),
        name: "Loans".to_owned(),
    };
    assert_eq!(
        named.to_string(),
        "You can't open Loans, which this version uses. Ask the owner to share it."
    );
    let unnamed = AppError::DataUnavailable {
        database_id: Uuid::nil(),
        name: String::new(),
    };
    assert!(
        unnamed
            .to_string()
            .contains("does not exist or you cannot open it")
    );
}

#[tokio::test]
async fn a_handed_in_limit_counts_one_viewer_and_app_across_its_clones() {
    use crate::domain::ports::{
        DynQueryRateLimit, LOCAL_RUNS_PER_WINDOW, LocalQueryRateLimit, QueryRateLimit,
    };
    let limit = DynQueryRateLimit::new(LocalQueryRateLimit::default());
    let other = limit.clone();
    let viewer = MacroUserIdStr::try_from("macro|ada@example.com".to_owned()).expect("user");
    let app = Uuid::from_u128(0xa99);
    for _ in 0..LOCAL_RUNS_PER_WINDOW {
        assert!(limit.admit(&viewer, app).await.expect("admit"));
    }
    // A clone shares the count, as every tool context in a host does.
    assert!(!other.admit(&viewer, app).await.expect("admit"));
    assert!(
        other
            .admit(&viewer, Uuid::from_u128(0xb99))
            .await
            .expect("admit")
    );
}

#[test]
fn an_outline_names_each_declared_database_once_and_the_actions_in_order() {
    let loans = Uuid::now_v7();
    let people = Uuid::now_v7();
    let table = Uuid::now_v7();
    let manifest: AppManifest = serde_json::from_value(serde_json::json!({
        "reads": [
            {"databaseId": loans, "tableIds": [table], "name": "Loans"},
            {"databaseId": people, "tableIds": [table], "name": "People"},
        ],
        "writes": [{"databaseId": loans, "tableIds": [table], "name": "Loans"}],
        "actions": [
            {"name": "addLoan", "kind": "addRow", "databaseId": loans, "tableId": table},
            {"name": "closeLoan", "kind": "updateRow", "databaseId": loans, "tableId": table},
        ],
    }))
    .unwrap();
    let version = AppVersion {
        version: 3,
        source: AppSource::default(),
        queries: Vec::new(),
        manifest,
        note: String::new(),
        created_by: "macro|owner@example.com".to_owned(),
        created_at: Utc::now(),
    };
    let id = Uuid::now_v7();

    let outline = AppOutline::of(id, "Loan board".to_owned(), &version);

    assert_eq!(
        outline,
        AppOutline {
            id,
            name: "Loan board".to_owned(),
            databases: vec![(loans, "Loans".to_owned()), (people, "People".to_owned())],
            actions: vec!["addLoan".to_owned(), "closeLoan".to_owned()],
        }
    );
}
