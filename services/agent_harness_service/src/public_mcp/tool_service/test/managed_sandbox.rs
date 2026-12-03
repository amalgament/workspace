//! What a sandboxed coder is listed on Macro's server.
//!
//! The coder works on direct tools: the egress keeps only
//! `DIRECT_STARTER_TOOLS` and `MANAGED_SANDBOX_MACRO_TOOLS` of this server's
//! listing for a managed sandbox and lists the meta-tools beside them
//! (`agent_egress::domain::sandbox_tools`, `direct_tools`). These tests run
//! the egress's cut over the listings this server answers with (the full
//! catalog, and the code-mode surface where code mode is offered), as the
//! egress hands them to the sandbox, and pin the size.
//!
//! ```text
//! cargo test -p agent_harness_service --lib managed_sandbox -- --nocapture
//! ```

use super::*;
use agent_egress::domain::approval::{MACRO_SERVER_SLUG, spends_owner_access};
use agent_egress::domain::direct_tools::{DIRECT_STARTER_TOOLS, META_TOOLS, meta_tool_definitions};
use agent_egress::domain::sandbox_tools::{MANAGED_SANDBOX_MACRO_TOOLS, MacroCatalog};

/// The most a managed sandbox's listing of Macro's server may weigh, in
/// bytes of the JSON-RPC answer the egress sends. The lookups came to about
/// 39 KB in production and the code-project tools add about 18 KB. At 3 to
/// 4 bytes a token 64 KB is 16k to 21k tokens, about a tenth of the
/// 200k-token prompt ceiling the metered model proxy enforces, leaving the
/// rest for the coder's own prompt, its code-mode tools and the
/// conversation. The full listing was about 770 KB, more than the whole
/// ceiling. Raised from 60 KB on purpose for code projects (the coder's
/// default place to save work), and from 64 KB on purpose for CreateApp,
/// EditApp and ReadApp (about 14 KB: without them a coder asked for an app
/// cannot make one people open) and ReadTeamMemory and ProposeTeamMemory
/// (about 2 KB: code mode has no team memory); measured 86,268 bytes with
/// them, so 90 KB. Raised again on purpose (2026-11-20) for the app
/// contract's labeled cells, `tables` self-test and app capabilities, which
/// CreateApp and EditApp both carry: measured 104,407 bytes, so 108 KB.
/// Set again on purpose (2026-11-26, coordinator's call) after app actions,
/// CRM lookups and `workspace.me()` grew the app contract to 132,280 bytes:
/// the contract now rides on CreateApp alone (EditApp points to it), the
/// app test tools stay out of the coder's list (the workspace AI tests
/// apps), and the listing measured 112,513 bytes, so 116 KB, about 3% over.
/// Set again on purpose (2026-11-27, owner decision: the coder works on
/// direct tools) for the direct starter set (QueryDatabase, DescribeDatabase,
/// CreateDocument, ReplaceDocumentContent) and the three meta-tools, which
/// replace code mode: measured 146,807 bytes, so 150 KB. The session as a
/// whole stays within its own unchanged budget below, since `macro_internal`
/// no longer lists code mode to the coder.
/// Never raise it to make another tool fit.
const MANAGED_SANDBOX_LISTING_BUDGET: usize = 150_000;

/// What the egress hands a managed sandbox for `listed`, this server's
/// answer to `tools/list`: cut to the core where the listing is the full
/// catalog, each tool that spends the owner's access given the actor choice,
/// then the meta-tools.
fn served_to_a_managed_sandbox(listed: impl Iterator<Item = Tool>) -> Vec<serde_json::Value> {
    let mut tools: Vec<serde_json::Value> = listed
        .map(|tool| serde_json::to_value(tool).expect("a tool definition serializes"))
        .collect();
    MacroCatalog::ManagedSandbox.cut(&mut tools);
    for tool in &mut tools {
        let name = tool["name"].as_str().unwrap_or_default().to_owned();
        if spends_owner_access(MACRO_SERVER_SLUG, &name)
            && let Some(schema) = tool["inputSchema"].as_object_mut()
        {
            ai_toolset::actor::add_actor_schema(schema);
        }
    }
    tools.extend(meta_tool_definitions());
    tools
}

fn sorted_names(tools: &[serde_json::Value]) -> Vec<String> {
    let mut names: Vec<String> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap_or_default().to_owned())
        .collect();
    names.sort();
    names
}

/// The listing a prepaid deployment's server answers with: no code mode, so
/// every direct tool, with every capability on (code projects included), the
/// largest a sandbox can be handed. `tools_for_all_capabilities` rather than
/// marking code projects wired, which would change every other test here.
fn managed_sandbox_listing() -> Vec<serde_json::Value> {
    let toolset = ai_tools::tools_for_all_capabilities(ai_tools::AiHost::Mcp).toolset;
    served_to_a_managed_sandbox(definitions(&toolset))
}

#[test]
fn every_core_tool_is_served_here() {
    let toolset = ai_tools::tools_for_all_capabilities(ai_tools::AiHost::Mcp).toolset;
    for name in MANAGED_SANDBOX_MACRO_TOOLS {
        assert!(
            toolset.tools.contains_key(*name),
            "{name} is not a public MCP tool: a managed sandbox would silently lose it"
        );
    }
}

/// The coder builds apps people open with CreateApp, not as code projects,
/// and reads and proposes team memory, which code mode does not reach.
#[test]
fn a_managed_sandbox_lists_the_app_tools() {
    let names = sorted_names(&managed_sandbox_listing());
    for tool in [
        "CreateApp",
        "EditApp",
        "ReadApp",
        "ReadTeamMemory",
        "ProposeTeamMemory",
    ] {
        assert!(
            names.iter().any(|name| name == tool),
            "{tool} is not listed"
        );
    }
}

/// What the coder reads about apps is the real contract, the one the app
/// frame runs: `workspace.readRows` and friends, `{databaseId, tableIds}`,
/// the theme kit. Not the shapes a coder guessed without it
/// (`workspace.database(id)`, ES imports).
#[test]
fn the_coder_reads_the_real_app_contract() {
    let listing = managed_sandbox_listing();
    let create = listing
        .iter()
        .find(|tool| tool["name"] == "CreateApp")
        .expect("CreateApp is listed");
    let description = create["description"].as_str().unwrap_or_default();
    for needle in [
        "workspace.readRows",
        "workspace.addRow",
        "workspace.updateRow",
        "databaseId",
        "tableIds",
        "--amg-",
        "amg-card",
    ] {
        assert!(
            description.contains(needle),
            "CreateApp's description lacks {needle}"
        );
    }
    for needle in [
        "CreateApp",
        "workspace.readRows",
        "databaseId, tableIds",
        "--amg-",
    ] {
        assert!(
            SANDBOX_SYSTEM_MD.contains(needle),
            "SYSTEM.md lacks {needle}"
        );
    }
    assert!(!SANDBOX_SYSTEM_MD.contains("workspace.database("));
}

#[test]
fn a_managed_sandbox_listing_stays_within_its_budget() {
    let listing = managed_sandbox_listing();
    let tools = listing.len();
    // The direct catalog plus the coder's own core (its code-project tools
    // among them) and the meta-tools; no code mode.
    let mut core: Vec<String> = DIRECT_STARTER_TOOLS
        .iter()
        .chain(MANAGED_SANDBOX_MACRO_TOOLS)
        .chain(META_TOOLS.iter())
        .map(|name| (*name).to_owned())
        .collect();
    core.sort();
    core.dedup();
    assert_eq!(sorted_names(&listing), core);
    for code_project in ["CreateCodeProject", "WriteFiles", "CreateDraft", "MergeDraft"] {
        assert!(core.iter().any(|name| name == code_project), "{code_project}");
    }
    assert!(!core.iter().any(|name| name == "ExecuteCode"));

    let answer = serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": listing}});
    let bytes = serde_json::to_vec(&answer)
        .expect("the answer serializes")
        .len();
    println!("managed sandbox listing: {bytes} bytes for {tools} tools");
    assert!(
        bytes <= MANAGED_SANDBOX_LISTING_BUDGET,
        "a managed sandbox's listing grew to {bytes} bytes (limit {MANAGED_SANDBOX_LISTING_BUDGET}); \
         leave a tool to SearchTools instead of raising the limit"
    );
}

/// A deployment whose server offers code mode answers with only its three
/// entrypoints. The coder has no code mode: it gets the meta-tools alone,
/// never `ExecuteCode`.
#[test]
fn a_code_mode_listing_never_reaches_a_managed_sandbox() {
    let code_mode = agent_code_mode::inbound::toolset::user_toolset();
    let listing = served_to_a_managed_sandbox(definitions(&code_mode));
    assert_eq!(
        sorted_names(&listing),
        ["CallTool", "DescribeTool", "SearchTools"]
    );
}

/// The most every tool listing a managed sandbox's session is handed may
/// weigh together, with its SYSTEM.md, in bytes: `macro` (the direct listing
/// above) and `macro_internal` (session and review tools, no code mode). Connected
/// apps are not handed to it at all
/// (`EgressProvisioner::with_managed_sandbox_apps_through_connections`); the
/// owner's custom and shared servers are, and are the owner's own size, and
/// `macro-preview` is one short tool. At 3 to 4 bytes a token this is 50k to
/// 67k tokens, so with opencode's own prompt and tools (about 15k) and a
/// first message the coder starts under about 85k of the 200k-token ceiling.
/// Raised from 140 KB on purpose (2026-11-19): the session measured about
/// 173 KB before the app tools, which add about 12 KB; measured 207,177 bytes
/// with the app and team memory tools and the longer SYSTEM.md, so 215 KB
/// (about 70k tokens at most, still under compaction's 150k start).
/// Raised on purpose (2026-11-20) with the listing above: measured 226,172
/// bytes, so 230 KB (about 75k tokens at most).
const MANAGED_SANDBOX_SESSION_BUDGET: usize = 230_000;

/// The sandbox's own instructions, as the image installs them.
const SANDBOX_SYSTEM_MD: &str =
    include_str!("../../../../../../crates/agent_harness/container/SYSTEM.md");

fn listing_bytes(tools: &[serde_json::Value]) -> usize {
    let answer = serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": tools}});
    serde_json::to_vec(&answer)
        .expect("the answer serializes")
        .len()
}

#[test]
fn a_managed_sandbox_session_starts_within_its_budget() {
    let macro_tools = listing_bytes(&managed_sandbox_listing());
    // A managed sandbox's `macro_internal` lists no code mode.
    let internal: Vec<serde_json::Value> = crate::internal_mcp::listed_tools(false)
        .into_iter()
        .map(|tool| serde_json::to_value(tool).expect("a tool definition serializes"))
        .collect();
    let internal_tools = listing_bytes(&internal);
    let system = SANDBOX_SYSTEM_MD.len();
    let total = macro_tools + internal_tools + system;
    println!(
        "managed sandbox session: macro {macro_tools} bytes, macro_internal {internal_tools} bytes \
         ({} tools), SYSTEM.md {system} bytes, total {total} bytes",
        internal.len()
    );
    assert!(
        total <= MANAGED_SANDBOX_SESSION_BUDGET,
        "a managed sandbox's session grew to {total} bytes (limit {MANAGED_SANDBOX_SESSION_BUDGET})"
    );
}
