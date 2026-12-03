use super::*;
use serde_json::{Value, json};

fn listing(names: &[&str]) -> Vec<Value> {
    names
        .iter()
        .map(|name| json!({"name": name, "inputSchema": {"type": "object"}}))
        .collect()
}

fn names(tools: &[Value]) -> Vec<&str> {
    tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect()
}

#[test]
fn a_full_listing_is_cut_to_the_core() {
    let mut tools = listing(&["ContentSearch", "EditPresentation", "SelfKnowledge"]);
    MacroCatalog::ManagedSandbox.cut(&mut tools);
    assert_eq!(names(&tools), ["ContentSearch", "SelfKnowledge"]);
}

/// A deployment whose public MCP serves code mode answers with its three
/// entrypoints, none of them in the core: the runner catalog passes them
/// through rather than leave nothing.
#[test]
fn a_code_mode_listing_passes_through() {
    let code_mode = ["ExecuteCode", "DescribeCodeTools", "ReadCodeDocs"];
    let mut tools = listing(&code_mode);
    MacroCatalog::Runner.cut(&mut tools);
    assert_eq!(names(&tools), code_mode);
}

#[test]
fn a_listing_the_cut_would_empty_passes_through() {
    let mut tools = listing(&["EditPresentation", "ListCompanies"]);
    MacroCatalog::Runner.cut(&mut tools);
    assert_eq!(names(&tools), ["EditPresentation", "ListCompanies"]);
}

/// A direct catalog (the chat runner's, the sandboxed coder's) never
/// carries code mode: a code-mode listing, or one beside the direct tools,
/// is cut by name, even to nothing.
#[test]
fn a_direct_catalog_never_passes_code_mode_through() {
    for catalog in [MacroCatalog::Direct, MacroCatalog::ManagedSandbox] {
        let mut tools = listing(&["ExecuteCode", "DescribeCodeTools", "ReadCodeDocs"]);
        catalog.cut(&mut tools);
        assert!(tools.is_empty(), "{catalog:?}: {:?}", names(&tools));

        let mut tools = listing(&["ExecuteCode", "ContentSearch", "ReadCodeDocs"]);
        catalog.cut(&mut tools);
        assert_eq!(names(&tools), ["ContentSearch"], "{catalog:?}");
    }
}

/// The coder works on direct tools: the starter set and its own core,
/// the code-project tools included, with the meta-tools for the rest.
#[test]
fn a_managed_sandbox_is_listed_the_starter_set_and_its_code_project_tools() {
    let mut tools = listing(&[
        "ContentSearch",
        "QueryDatabase",
        "CreateDocument",
        "CreateCodeProject",
        "WriteFiles",
        "MergeDraft",
        "ListCompanies",
        "EditPresentation",
    ]);
    MacroCatalog::ManagedSandbox.cut(&mut tools);
    assert_eq!(
        names(&tools),
        [
            "ContentSearch",
            "QueryDatabase",
            "CreateDocument",
            "CreateCodeProject",
            "WriteFiles",
            "MergeDraft"
        ]
    );
    assert!(MacroCatalog::ManagedSandbox.is_direct());
    assert!(MacroCatalog::Direct.is_direct());
    assert!(!MacroCatalog::Runner.is_direct());
    assert!(!MacroCatalog::Full.is_direct());
}

#[test]
fn a_full_catalog_keeps_everything() {
    let mut tools = listing(&["ContentSearch", "EditPresentation"]);
    MacroCatalog::Full.cut(&mut tools);
    assert_eq!(names(&tools), ["ContentSearch", "EditPresentation"]);
}

/// A coder asked for an app must be able to make one people can open, not
/// only save source files (production stress test, 2026-11-19).
#[test]
fn a_managed_sandbox_can_build_apps() {
    let mut tools = listing(&["CreateApp", "EditApp", "ReadApp", "EditPresentation"]);
    MacroCatalog::ManagedSandbox.cut(&mut tools);
    assert_eq!(names(&tools), ["CreateApp", "EditApp", "ReadApp"]);
}

/// The coder reads team memory and proposes what it learns with no search.
#[test]
fn a_managed_sandbox_reads_and_proposes_team_memory() {
    let mut tools = listing(&["ReadTeamMemory", "ProposeTeamMemory", "UpdateTeamMemory"]);
    MacroCatalog::ManagedSandbox.cut(&mut tools);
    assert_eq!(names(&tools), ["ReadTeamMemory", "ProposeTeamMemory"]);
}

/// A runner's catalog keeps a managed sandbox's core plus the app and
/// dashboard tools, and a managed sandbox's own cut is unchanged by them.
#[test]
fn the_runner_catalog_adds_apps_and_dashboards_to_the_core() {
    let full = [
        "ContentSearch",
        "CreateApp",
        "ListApps",
        "CreateDashboard",
        "EditPresentation",
    ];
    let mut runner = listing(&full);
    MacroCatalog::Runner.cut(&mut runner);
    assert_eq!(
        names(&runner),
        ["ContentSearch", "CreateApp", "ListApps", "CreateDashboard"]
    );
    let mut sandbox = listing(&full);
    MacroCatalog::ManagedSandbox.cut(&mut sandbox);
    assert_eq!(names(&sandbox), ["ContentSearch", "CreateApp"]);
}

/// A direct runner is listed only the starter set; the rest is reached
/// through the meta-tools, which the egress lists beside it.
#[test]
fn the_direct_catalog_keeps_only_the_starter_set() {
    let mut tools = listing(&["ContentSearch", "QueryDatabase", "CreateApp", "EditPresentation"]);
    MacroCatalog::Direct.cut(&mut tools);
    assert_eq!(names(&tools), ["ContentSearch", "QueryDatabase"]);
}

/// What a direct caller may call by name is exactly what its listing keeps,
/// and never code mode.
#[test]
fn a_direct_catalog_lists_by_name_only_its_eager_tools() {
    assert!(MacroCatalog::Direct.lists("QueryDatabase"));
    assert!(!MacroCatalog::Direct.lists("CreateCodeProject"));
    assert!(!MacroCatalog::Direct.lists("ListCompanies"));
    assert!(MacroCatalog::ManagedSandbox.lists("QueryDatabase"));
    assert!(MacroCatalog::ManagedSandbox.lists("CreateCodeProject"));
    assert!(!MacroCatalog::ManagedSandbox.lists("ListCompanies"));
    for catalog in [MacroCatalog::Direct, MacroCatalog::ManagedSandbox] {
        assert!(!catalog.lists("ExecuteCode"), "{catalog:?}");
        assert!(!catalog.lists("readcodedocs"), "{catalog:?}");
    }
}

#[test]
fn a_catalog_is_requested_only_by_a_known_value() {
    assert_eq!(MacroCatalog::requested(Some("runner")), Some(MacroCatalog::Runner));
    assert_eq!(MacroCatalog::requested(Some("direct")), Some(MacroCatalog::Direct));
    assert_eq!(MacroCatalog::requested(Some("full")), None);
    assert_eq!(MacroCatalog::requested(None), None);
}
