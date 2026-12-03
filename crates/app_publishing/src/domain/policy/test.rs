use uuid::uuid;
use workspace_apps::domain::models::{CellShape, DeclaredFile};
use workspace_query::{QueryFilters, QueryKind, QuerySpec};

use super::*;

const LISTINGS_DB: Uuid = uuid!("0d000000-0000-0000-0000-000000000001");
const LISTINGS: Uuid = uuid!("0d000000-0000-0000-0000-000000000002");
const REQUESTS_DB: Uuid = uuid!("0d000000-0000-0000-0000-000000000003");
const REQUESTS: Uuid = uuid!("0d000000-0000-0000-0000-000000000004");
const OTHER_TABLE: Uuid = uuid!("0d000000-0000-0000-0000-000000000005");
const KEY: Uuid = uuid!("0d000000-0000-0000-0000-000000000006");

fn declared(database_id: Uuid, table_id: Uuid) -> DeclaredDatabase {
    DeclaredDatabase {
        database_id,
        table_ids: vec![table_id],
        name: String::new(),
    }
}

fn manifest() -> AppManifest {
    AppManifest {
        reads: vec![declared(LISTINGS_DB, LISTINGS)],
        writes: vec![declared(REQUESTS_DB, REQUESTS)],
        ..AppManifest::default()
    }
}

fn query(name: &str, source: RecordSource) -> NamedQuery {
    NamedQuery {
        name: name.to_owned(),
        query: QuerySpec {
            source,
            filters: QueryFilters::default(),
            query: QueryKind::Count,
        },
    }
}

fn queries() -> Vec<NamedQuery> {
    vec![
        query(
            "listings",
            RecordSource::DatabaseRows { table_id: LISTINGS },
        ),
        query("myTasks", RecordSource::Tasks),
        query(
            "elsewhere",
            RecordSource::DatabaseRows {
                table_id: OTHER_TABLE,
            },
        ),
    ]
}

fn columns(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn insert(names: &[&str]) -> InsertGrant {
    InsertGrant {
        database_id: REQUESTS_DB,
        table_id: REQUESTS,
        columns: columns(names),
    }
}

fn request() -> PublishRequest {
    PublishRequest {
        audience: Audience::Public,
        queries: columns(&["listings"]),
        inserts: vec![insert(&["name", "email", "listing"])],
        ai: AiAccess::Off,
    }
}

fn policy() -> PublicationPolicy {
    policy_for(&manifest(), &queries(), request()).expect("publishable")
}

#[test]
fn a_version_on_declared_tables_publishes_as_asked() {
    let policy = policy();
    assert_eq!(policy.audience, Audience::Public);
    assert_eq!(policy.queries, columns(&["listings"]));
    assert_eq!(policy.inserts, vec![insert(&["name", "email", "listing"])]);
    assert_eq!(policy.ai, AiAccess::Off);
}

#[test]
fn personal_records_block_publishing() {
    for (set, right) in [
        (
            AppManifest {
                contacts: true,
                ..manifest()
            },
            PersonalRight::Contacts,
        ),
        (
            AppManifest {
                companies: true,
                ..manifest()
            },
            PersonalRight::Companies,
        ),
        (
            AppManifest {
                tasks: true,
                ..manifest()
            },
            PersonalRight::Tasks,
        ),
        (
            AppManifest {
                create_tasks: true,
                ..manifest()
            },
            PersonalRight::CreateTasks,
        ),
        (
            AppManifest {
                documents: true,
                ..manifest()
            },
            PersonalRight::Documents,
        ),
        (
            AppManifest {
                projects: true,
                ..manifest()
            },
            PersonalRight::Projects,
        ),
    ] {
        assert_eq!(
            policy_for(&set, &queries(), request()),
            Err(PublishError::PersonalData(vec![right]))
        );
    }
}

#[test]
fn only_queries_over_declared_tables_publish() {
    let ask = |name: &str| PublishRequest {
        queries: columns(&[name]),
        ..request()
    };
    assert_eq!(
        policy_for(&manifest(), &queries(), ask("missing")),
        Err(PublishError::UnknownQuery("missing".to_owned()))
    );
    // Tasks are the viewer's own records.
    assert_eq!(
        policy_for(&manifest(), &queries(), ask("myTasks")),
        Err(PublishError::QueryNotOnDeclaredTable("myTasks".to_owned()))
    );
    // A table the version never declared it reads.
    assert_eq!(
        policy_for(&manifest(), &queries(), ask("elsewhere")),
        Err(PublishError::QueryNotOnDeclaredTable(
            "elsewhere".to_owned()
        ))
    );
}

#[test]
fn a_query_that_depends_on_the_viewer_does_not_publish() {
    let mut mine = query(
        "listings",
        RecordSource::DatabaseRows { table_id: LISTINGS },
    );
    mine.query.filters.assigned_to_me = true;
    assert_eq!(
        policy_for(&manifest(), &[mine], request()),
        Err(PublishError::QueryDependsOnViewer("listings".to_owned()))
    );
}

#[test]
fn inserts_go_only_to_declared_write_tables_with_chosen_columns() {
    let with = |grant: InsertGrant| PublishRequest {
        inserts: vec![grant],
        ..request()
    };
    // Declared for reading, not writing.
    let read_table = InsertGrant {
        database_id: LISTINGS_DB,
        table_id: LISTINGS,
        columns: columns(&["name"]),
    };
    assert_eq!(
        policy_for(&manifest(), &queries(), with(read_table)),
        Err(PublishError::InsertNotDeclared)
    );
    // The right table under the wrong database.
    let wrong_database = InsertGrant {
        database_id: LISTINGS_DB,
        ..insert(&["name"])
    };
    assert_eq!(
        policy_for(&manifest(), &queries(), with(wrong_database)),
        Err(PublishError::InsertNotDeclared)
    );
    assert_eq!(
        policy_for(&manifest(), &queries(), with(insert(&[]))),
        Err(PublishError::InsertColumns)
    );
    assert_eq!(
        policy_for(&manifest(), &queries(), with(insert(&["  "]))),
        Err(PublishError::InsertColumns)
    );
    let too_many: Vec<String> = (0..=MAX_INSERT_COLUMNS).map(|n| format!("c{n}")).collect();
    let too_many: Vec<&str> = too_many.iter().map(String::as_str).collect();
    assert_eq!(
        policy_for(&manifest(), &queries(), with(insert(&too_many))),
        Err(PublishError::InsertColumns)
    );
    let twice = PublishRequest {
        inserts: vec![insert(&["name"]), insert(&["email"])],
        ..request()
    };
    assert_eq!(
        policy_for(&manifest(), &queries(), twice),
        Err(PublishError::DuplicateInsert)
    );
}

#[test]
fn nothing_to_publish_is_a_static_page_and_too_much_is_refused() {
    let empty = PublishRequest {
        queries: BTreeSet::new(),
        inserts: Vec::new(),
        ..request()
    };
    // A static page publishes with no data grants.
    let published = policy_for(&manifest(), &queries(), empty).expect("a static app publishes");
    assert!(published.queries.is_empty() && published.inserts.is_empty());
    let names: Vec<String> = (0..=MAX_QUERIES).map(|n| format!("q{n}")).collect();
    let many = PublishRequest {
        queries: names.into_iter().collect(),
        ..request()
    };
    assert_eq!(
        policy_for(&manifest(), &queries(), many),
        Err(PublishError::TooMany)
    );
}

#[test]
fn ai_needs_a_cap_in_range_on_the_business_key() {
    let with = |daily_calls| PublishRequest {
        ai: AiAccess::OwnKey {
            key_id: KEY,
            daily_calls,
        },
        ..request()
    };
    for bad in [0, MAX_DAILY_AI_CALLS + 1] {
        assert_eq!(
            policy_for(&manifest(), &queries(), with(bad)),
            Err(PublishError::AiCap)
        );
    }
    assert!(policy_for(&manifest(), &queries(), with(100)).is_ok());
}

#[test]
fn a_visitor_runs_only_ticked_queries() {
    let policy = policy();
    assert_eq!(
        authorize(
            &policy,
            &VisitorCall::RunQuery {
                name: "listings".to_owned()
            }
        ),
        Ok(Permit::Data)
    );
    assert_eq!(
        authorize(
            &policy,
            &VisitorCall::RunQuery {
                name: "elsewhere".to_owned()
            }
        ),
        Err(Refusal::NotPublished)
    );
}

#[test]
fn a_visitor_adds_rows_only_with_allowed_columns() {
    let policy = policy();
    let add = |table_id, names: &[&str]| VisitorCall::AddRow {
        database_id: REQUESTS_DB,
        table_id,
        columns: columns(names),
    };
    assert_eq!(
        authorize(&policy, &add(REQUESTS, &["name", "email"])),
        Ok(Permit::Data)
    );
    assert_eq!(
        authorize(&policy, &add(REQUESTS, &["name", "status"])),
        Err(Refusal::Column)
    );
    assert_eq!(
        authorize(&policy, &add(REQUESTS, &[])),
        Err(Refusal::Column)
    );
    assert_eq!(
        authorize(&policy, &add(OTHER_TABLE, &["name"])),
        Err(Refusal::NotPublished)
    );
}

#[test]
fn everything_else_a_page_asks_for_is_refused() {
    let policy = policy();
    for call in [
        VisitorCall::UpdateRow,
        VisitorCall::ReadRowsSql,
        VisitorCall::PersonalData,
        VisitorCall::OutsideAction,
    ] {
        assert_eq!(
            authorize(&policy, &call),
            Err(Refusal::NotPublished),
            "{call:?}"
        );
    }
    assert_eq!(authorize(&policy, &VisitorCall::Ai), Err(Refusal::NoAi));
}

#[test]
fn ai_runs_only_on_the_business_key_under_its_cap() {
    let policy = policy_for(
        &manifest(),
        &queries(),
        PublishRequest {
            ai: AiAccess::OwnKey {
                key_id: KEY,
                daily_calls: 100,
            },
            ..request()
        },
    )
    .expect("publishable");
    assert_eq!(
        authorize(&policy, &VisitorCall::Ai),
        Ok(Permit::AiOnOwnKey {
            key_id: KEY,
            daily_calls: 100
        })
    );
}

fn invite(queries: &[&str]) -> PublishRequest {
    PublishRequest {
        audience: Audience::Invite,
        queries: columns(queries),
        ..request()
    }
}

fn with_image_host() -> AppManifest {
    AppManifest {
        image_hosts: vec!["images.example.com".to_owned()],
        ..manifest()
    }
}

#[test]
fn downloads_print_and_clipboard_do_not_block_publishing() {
    for set in [
        AppManifest {
            downloads: true,
            ..manifest()
        },
        AppManifest {
            print: true,
            ..manifest()
        },
        AppManifest {
            clipboard: true,
            ..manifest()
        },
    ] {
        assert_eq!(policy_for(&set, &queries(), request()), Ok(policy()));
        assert_eq!(manifest_rights(&set), ManifestRights::default());
    }
}

#[test]
fn creating_documents_blocks_publishing() {
    let set = AppManifest {
        create_documents: true,
        ..manifest()
    };
    assert_eq!(
        policy_for(&set, &queries(), request()),
        Err(PublishError::Withheld(vec![WithheldRight::CreateDocuments]))
    );
    assert_eq!(
        policy_for(&set, &queries(), invite(&["listings"])),
        Err(PublishError::Withheld(vec![WithheldRight::CreateDocuments]))
    );
}

#[test]
fn workspace_files_block_publishing_until_owners_can_mark_them_public() {
    let set = AppManifest {
        files: vec![DeclaredFile {
            file_id: KEY,
            name: String::new(),
        }],
        ..manifest()
    };
    assert_eq!(
        policy_for(&set, &queries(), request()),
        Err(PublishError::Withheld(vec![WithheldRight::Files]))
    );
}

#[test]
fn personal_records_are_reported_before_withheld_rights() {
    let set = AppManifest {
        contacts: true,
        create_documents: true,
        ..manifest()
    };
    assert_eq!(
        policy_for(&set, &queries(), request()),
        Err(PublishError::PersonalData(vec![PersonalRight::Contacts]))
    );
}

#[test]
fn image_hosts_publish_to_the_public() {
    let policy = policy_for(&with_image_host(), &queries(), request()).expect("publishable");
    assert_eq!(policy.queries, columns(&["listings"]));
}

#[test]
fn image_hosts_publish_to_invitees_only_without_queries() {
    assert_eq!(
        policy_for(&with_image_host(), &queries(), invite(&["listings"])),
        Err(PublishError::ImageHostsWithInviteQueries)
    );
    let policy = policy_for(&with_image_host(), &queries(), invite(&[])).expect("publishable");
    assert_eq!(policy.audience, Audience::Invite);
    assert!(policy.queries.is_empty());
    // Without image hosts the same invite publication may run queries.
    assert!(policy_for(&manifest(), &queries(), invite(&["listings"])).is_ok());
}

#[test]
fn the_cell_shape_is_carried_not_judged() {
    for cells in [None, Some(CellShape::Raw), Some(CellShape::Labeled)] {
        let set = AppManifest {
            cells,
            ..manifest()
        };
        assert_eq!(manifest_rights(&set), ManifestRights::default());
        assert_eq!(policy_for(&set, &queries(), request()), Ok(policy()));
    }
}

#[test]
fn a_refusal_says_in_plain_words_why_an_app_cant_be_published() {
    let message = PublishError::PersonalData(vec![PersonalRight::Companies, PersonalRight::CreateTasks])
        .to_string();
    assert_eq!(
        message,
        "This app can't be published because it reads your CRM companies and creates tasks. \
         Those only work for someone signed in to your workspace, and visitors are not. Make a \
         version without them to publish it."
    );
    assert!(!message.contains('['));
    let withheld = PublishError::Withheld(vec![WithheldRight::Files]).to_string();
    assert!(withheld.contains("shows files from the workspace"), "{withheld}");
}
