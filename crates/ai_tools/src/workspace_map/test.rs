use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|owner@example.com").unwrap()
}

fn database(name: &str, tables: &[&str]) -> MapDatabase {
    MapDatabase {
        id: uuid::Uuid::now_v7().to_string(),
        name: name.to_owned(),
        tables: tables.iter().map(|table| (*table).to_owned()).collect(),
    }
}

fn map(databases: Vec<MapDatabase>) -> WorkspaceMap {
    WorkspaceMap {
        databases: Section::Read(databases),
        apps: Section::Read(Vec::new()),
        connections: Section::Read(vec![MapConnection {
            app: "hubspot".into(),
            name: "HubSpot".into(),
            enabled: true,
        }]),
        projects: Section::Read(vec![MapProject {
            id: uuid::Uuid::nil(),
            name: "Company site".into(),
            kind: ProjectKind::Site,
        }]),
    }
}

#[test]
fn the_map_names_each_database_with_its_id_and_tables() {
    let loans = database(
        "Loan Pipeline",
        &["Loans", "Borrowers", "Lenders", "Notes", "Archive"],
    );
    let text = render(&map(vec![loans.clone()]));

    assert!(text.contains(MAP_HEADING), "{text}");
    assert!(
        text.contains(&format!(
            "- Loan Pipeline (id {}): tables Loans, Borrowers, Lenders, Notes, +1 more",
            loans.id
        )),
        "{text}"
    );
    assert!(text.contains("- HubSpot (hubspot)"), "{text}");
    assert!(
        text.contains("- Company site (id 00000000-0000-0000-0000-000000000000, site)"),
        "{text}"
    );
}

#[test]
fn a_large_workspace_stays_within_the_budget_and_counts_what_it_leaves_out() {
    let long = "A database with a very long name that goes on and on and on and on";
    let databases = (0..300)
        .map(|_| {
            database(
                long,
                &["First table name", "Second", "Third", "Fourth", "Fifth"],
            )
        })
        .collect();
    let text = render(&map(databases));

    assert!(text.len() <= MAP_BYTES, "{} bytes", text.len());
    let shown = text.lines().filter(|line| line.contains("(id ")).count();
    assert!(shown >= 2, "{text}");
    // 300 databases, one code project, one app: everything not shown is counted.
    let more: usize = text
        .lines()
        .find(|line| line.ends_with("more: ListDatabases"))
        .and_then(|line| line.trim_start_matches("- ").split(' ').next())
        .and_then(|count| count.parse().ok())
        .expect("the databases left out are counted");
    assert_eq!(shown - 1 + more, 300, "{text}");
    assert!(text.contains("…"), "long names are cut: {text}");
}

#[test]
fn the_map_names_each_built_app_with_its_data_and_actions() {
    let loans_db = uuid::Uuid::now_v7();
    let mut map = map(Vec::new());
    map.apps = Section::Read(vec![
        MapApp {
            id: uuid::Uuid::nil(),
            name: "Loan board".into(),
            databases: vec![(loans_db, "Loan Pipeline".into())],
            actions: vec![
                "addLoan".into(),
                "closeLoan".into(),
                "a".into(),
                "b".into(),
                "c".into(),
                "d".into(),
            ],
        },
        MapApp {
            id: uuid::Uuid::max(),
            name: "Notes".into(),
            databases: Vec::new(),
            actions: Vec::new(),
        },
    ]);
    let text = render(&map);

    assert!(text.contains("Apps built in this workspace"), "{text}");
    assert!(
        text.contains(&format!(
            "- Loan board (id 00000000-0000-0000-0000-000000000000): data Loan Pipeline id {loans_db}; actions addLoan, closeLoan, a, b, c, +1 more"
        )),
        "{text}"
    );
    assert!(
        text.contains("- Notes (id ffffffff-ffff-ffff-ffff-ffffffffffff)\n"),
        "{text}"
    );
}

#[test]
fn a_workspace_with_many_apps_and_databases_stays_within_the_budget() {
    let long = "A database with a very long name that goes on and on and on and on";
    let databases = (0..50)
        .map(|_| database(long, &["First", "Second"]))
        .collect();
    let mut map = map(databases);
    map.apps = Section::Read(
        (0..APPS_SHOWN)
            .map(|_| MapApp {
                id: uuid::Uuid::now_v7(),
                name: "An app with a long name that keeps going and going".into(),
                databases: (0..5)
                    .map(|_| (uuid::Uuid::now_v7(), long.to_owned()))
                    .collect(),
                actions: (0..10).map(|index| format!("action{index}")).collect(),
            })
            .collect(),
    );
    let text = render(&map);

    assert!(text.len() <= MAP_BYTES, "{} bytes", text.len());
    assert!(text.contains("Apps built in this workspace"), "{text}");
}

#[test]
fn names_cannot_break_the_map_lines() {
    let text = render(&map(vec![database(
        "Evil\n# Heading\tname `code`",
        &["a\nb"],
    )]));

    assert!(text.contains("- Evil # Heading name 'code' (id "), "{text}");
    assert!(!text.contains("\n# Heading"), "{text}");
    assert!(text.contains("tables a b"), "{text}");
}

#[test]
fn an_empty_workspace_says_so_and_leaves_out_code_projects() {
    let text = render(&WorkspaceMap {
        databases: Section::Read(Vec::new()),
        apps: Section::Read(Vec::new()),
        connections: Section::Read(Vec::new()),
        projects: Section::Read(Vec::new()),
    });

    assert!(
        text.contains("Databases, newest first:\n- none\n"),
        "{text}"
    );
    assert!(text.contains("Connected apps:\n- none\n"), "{text}");
    assert!(!text.contains("Code projects"), "{text}");
}

#[test]
fn a_part_that_could_not_be_read_points_at_its_list_tool() {
    let mut map = map(Vec::new());
    map.databases = Section::Unavailable;
    let text = render(&map);

    assert!(
        text.contains("Databases, newest first: could not be read just now; use ListDatabases."),
        "{text}"
    );
    assert!(!map.is_complete());
}

/// Counts reads; fails the databases read when asked to.
struct Source {
    reads: AtomicUsize,
    fail_databases: bool,
}

impl Source {
    fn new(fail_databases: bool) -> Self {
        Self {
            reads: AtomicUsize::new(0),
            fail_databases,
        }
    }
}

#[async_trait]
impl WorkspaceMapSource for Source {
    async fn databases(&self, _: &MacroUserIdStr<'static>) -> anyhow::Result<Vec<MapDatabase>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.fail_databases {
            anyhow::bail!("unavailable");
        }
        Ok(vec![database("Leads", &["Leads"])])
    }

    async fn apps(&self, _: &MacroUserIdStr<'static>) -> anyhow::Result<Vec<MapApp>> {
        Ok(Vec::new())
    }

    async fn connections(&self, _: &MacroUserIdStr<'static>) -> anyhow::Result<Vec<MapConnection>> {
        Ok(Vec::new())
    }

    async fn code_projects(&self, _: &MacroUserIdStr<'static>) -> anyhow::Result<Vec<MapProject>> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn a_fresh_map_is_reused_and_a_stale_one_read_again() {
    let source = Source::new(false);
    let cache = WorkspaceMapCache::new(Duration::from_secs(60));

    let first = cache.rendered(&source, &user()).await;
    let second = cache.rendered(&source, &user()).await;
    assert_eq!(first, second);
    assert_eq!(source.reads.load(Ordering::SeqCst), 1);

    let expired = WorkspaceMapCache::new(Duration::ZERO);
    expired.rendered(&source, &user()).await;
    expired.rendered(&source, &user()).await;
    assert_eq!(source.reads.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_map_missing_a_part_is_not_kept() {
    let source = Source::new(true);
    let cache = WorkspaceMapCache::new(Duration::from_secs(60));

    let text = cache.rendered(&source, &user()).await;
    cache.rendered(&source, &user()).await;

    assert!(text.contains("could not be read just now"), "{text}");
    assert_eq!(source.reads.load(Ordering::SeqCst), 2);
}
