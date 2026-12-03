//! What a direct runner (`AI_RUNNER_TOOLS=direct`, the one-tool-surface
//! experiment) is listed on Macro's server, and what its tool search finds
//! in the real public catalog.
//!
//! The egress keeps only `DIRECT_STARTER_TOOLS` of this server's listing and
//! adds the three meta-tools (`agent_egress::domain::direct_tools`). These
//! tests run that cut over the full public catalog, pin the size, and check
//! (search quality and reach are tested DB-free in
//! `agent_inmem::domain::opencode::runner_config`).
//!
//! ```text
//! cargo test -p agent_harness_service --lib direct_catalog -- --nocapture
//! ```

use super::*;
use agent_egress::domain::approval::{MACRO_SERVER_SLUG, spends_owner_access};
use agent_egress::domain::direct_tools::{
    DIRECT_STARTER_TOOLS, META_TOOLS, describe, meta_tool_definitions,
};
use agent_egress::domain::sandbox_tools::MacroCatalog;

/// The most a direct runner's listing of Macro's server may weigh, in bytes
/// of the JSON-RPC answer: the starter set and the meta-tools, as listed.
/// Measured 66,001 bytes on 2026-11-25, so about 5% over. The target is a
/// runner's whole first turn well under 40,000 tokens. Never raise it to make
/// another tool fit: a tool outside the starter set is one `SearchTools` away.
const DIRECT_LISTING_BUDGET: usize = 69_500;

fn with_actor_choice(mut tools: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    for tool in &mut tools {
        let name = tool["name"].as_str().unwrap_or_default().to_owned();
        if spends_owner_access(MACRO_SERVER_SLUG, &name)
            && let Some(schema) = tool["inputSchema"].as_object_mut()
        {
            ai_toolset::actor::add_actor_schema(schema);
        }
    }
    tools
}

/// The full public catalog, as an outside MCP client is listed it, with
/// every capability on (custom connections, code projects, web search).
fn public_catalog() -> Vec<serde_json::Value> {
    let toolset = ai_tools::tools_for_all_capabilities(ai_tools::AiHost::Mcp).toolset;
    with_actor_choice(
        definitions(&toolset)
            .map(|tool| serde_json::to_value(tool).expect("a tool definition serializes"))
            .collect(),
    )
}

fn cut(catalog: MacroCatalog) -> Vec<serde_json::Value> {
    let toolset = ai_tools::tools_for_all_capabilities(ai_tools::AiHost::Mcp).toolset;
    let mut tools: Vec<serde_json::Value> = definitions(&toolset)
        .map(|tool| serde_json::to_value(tool).expect("a tool definition serializes"))
        .collect();
    catalog.cut(&mut tools);
    let mut tools = with_actor_choice(tools);
    if catalog == MacroCatalog::Direct {
        tools.extend(meta_tool_definitions());
    }
    tools
}

fn listing_bytes(tools: &[serde_json::Value]) -> usize {
    let answer = serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": tools}});
    serde_json::to_vec(&answer)
        .expect("the answer serializes")
        .len()
}

#[test]
fn every_starter_tool_is_public_and_no_meta_tool_is() {
    let toolset = ai_tools::tools_for(ai_tools::AiHost::Mcp).toolset;
    for name in DIRECT_STARTER_TOOLS {
        assert!(
            toolset.tools.contains_key(*name),
            "{name} is not a public MCP tool: a direct runner would silently lose it"
        );
    }
    for name in META_TOOLS {
        assert!(
            !toolset.tools.contains_key(name),
            "{name} is a public tool's name: the meta-tool would hide it"
        );
    }
}

/// Prints every public tool's size and the three listings' totals; pins the
/// direct listing's.
#[test]
fn a_direct_listing_stays_within_its_budget() {
    let mut sizes: Vec<(usize, String)> = public_catalog()
        .iter()
        .map(|tool| {
            (
                serde_json::to_vec(tool).map(|bytes| bytes.len()).unwrap_or(0),
                tool["name"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    sizes.sort_by(|left, right| right.cmp(left));
    for (bytes, name) in &sizes {
        println!("public tool {name}: {bytes} bytes");
    }
    let full = listing_bytes(&public_catalog());
    let runner = listing_bytes(&cut(MacroCatalog::Runner));
    let direct_tools = cut(MacroCatalog::Direct);
    let direct = listing_bytes(&direct_tools);
    let meta = listing_bytes(&meta_tool_definitions());
    let internal: Vec<serde_json::Value> = crate::internal_mcp::listed_tools(true)
        .into_iter()
        .map(|tool| serde_json::to_value(tool).expect("a tool definition serializes"))
        .collect();
    let internal = listing_bytes(&internal);
    println!(
        "listings: full {full} bytes ({} tools), runner {runner} bytes, direct {direct} bytes \
         ({} tools, meta-tools {meta} bytes), macro_internal {internal} bytes",
        sizes.len(),
        direct_tools.len()
    );
    assert!(
        direct <= DIRECT_LISTING_BUDGET,
        "a direct runner's listing grew to {direct} bytes (limit {DIRECT_LISTING_BUDGET})"
    );
}

#[test]
fn describe_gives_a_public_tools_schema_with_its_actor_choice() {
    let catalog = public_catalog();
    let text = describe(&catalog, "ListCompanies").expect("ListCompanies is described");
    let described: serde_json::Value = serde_json::from_str(&text).expect("json");
    assert!(described["inputSchema"]["properties"]["acting_as"].is_object());
}

/// The most a chat runner's own tool listings and rules may weigh together,
/// in bytes: `macro` (the starter set and meta-tools, not the full listing),
/// `macro_internal` without code mode, and RUNNER.md, which leads every
/// prompt. Measured 94,846 bytes on 2026-11-25 (about 27k tokens), so about
/// 5% over; opencode's own prompt and built-in tool definitions come on top.
/// The target is the whole first turn well under 40,000 tokens. Never raise
/// it to make a tool fit.
const RUNNER_FIRST_TURN_BUDGET: usize = 100_000;

#[test]
fn a_chat_runners_first_turn_stays_within_its_budget() {
    let direct = listing_bytes(&cut(MacroCatalog::Direct));
    let internal: Vec<serde_json::Value> = crate::internal_mcp::listed_tools(false)
        .into_iter()
        .map(|tool| serde_json::to_value(tool).expect("a tool definition serializes"))
        .collect();
    for tool in &internal {
        let name = tool["name"].as_str().unwrap_or_default();
        assert!(
            !["ExecuteCode", "DescribeCodeTools", "ReadCodeDocs"].contains(&name),
            "{name} is listed to a chat runner"
        );
    }
    let internal = listing_bytes(&internal);
    let rules = agent_inmem::domain::opencode::runner_config::RUNNER_RULES.len();
    let total = direct + internal + rules;
    println!(
        "chat runner first turn: macro {direct} bytes, macro_internal {internal} bytes, \
         RUNNER.md {rules} bytes, total {total} bytes"
    );
    assert!(
        total <= RUNNER_FIRST_TURN_BUDGET,
        "a chat runner's first turn grew to {total} bytes (limit {RUNNER_FIRST_TURN_BUDGET})"
    );
}
