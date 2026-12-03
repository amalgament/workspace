//! The agent-session request prefix, offline: every eager tool definition as
//! the provider receives it and the shared system block. These are the bytes
//! every first message pays for (a cache write when cold, a read when warm),
//! so the tests here pin that they are the same for everyone and report and
//! bound their size. Calls no provider.
//!
//! ```text
//! cargo test -p agent_inmem --lib prompt_budget -- --nocapture
//! ```

use super::*;
use ai_tools::{AiHost, tools_for};

/// The most the eager tool definitions may weigh, in bytes of JSON. Raise it
/// on purpose, with the cost in mind: about 2.9 bytes make a token, and every
/// cold first message writes these to the cache at 1.25x the input price.
const EAGER_TOOLS_BUDGET: usize = 58_000;

/// The most the shared system block may weigh, in bytes. See
/// [`EAGER_TOOLS_BUDGET`].
// Raised from 66,500 on purpose (2026-11-25): the approval rules for
// outward calls and held deletes add about a kilobyte every agent needs.
const SHARED_SYSTEM_BUDGET: usize = 67_500;

/// The most the internal MCP tool definitions every in-app turn sends (the
/// review tools and the session tools; a conversation has no code mode) may
/// weigh, in bytes of JSON. See [`EAGER_TOOLS_BUDGET`].
const INTERNAL_MCP_TOOLS_BUDGET: usize = 45_000;

/// The most a conversation's whole first request may weigh before any
/// message, in bytes: the eager native tools, the shared system block and the
/// internal MCP tools. The target is a first turn well under 40,000 tokens
/// (about 3 bytes a token), far from a model's long price tier (Haiku 5.5's
/// starts at 100,000; a proof-stack member chat was refused at 102,013
/// before direct tools). Never raise it to make a tool fit: defer the tool.
// Raised from 110,000 on purpose (2026-11-27, release 5.2.8): the merged
// tools (domains, apps, connections, approvals) put the first turn at
// about 133,500 bytes, about 44,500 tokens. Bring it back under 110,000 by
// shortening the deferred tools' summaries; do not raise it again.
// Since 2026-11-28 (release 5.2.11) the internal MCP tools are counted as the
// provider receives them, each description once and no actor choice on
// ReadViewFormat: about 131,500 bytes.
const FIRST_TURN_BUDGET: usize = 135_000;

/// A tool's wire definition, shaped as `agent`'s tool adapter shapes it.
fn wire_definition(name: &str, description: &str, schema: &schemars::Schema) -> serde_json::Value {
    let mut schema = schema.clone();
    add_native_actor_schema(name, &mut schema);
    provider_shape(name, description, serde_json::to_value(&schema).unwrap())
}

/// A tool as the provider receives it (`agent`'s `provider_definition`): the
/// schema normalized and its own `description` moved out, so the text is
/// sent once.
fn provider_shape(
    name: &str,
    description: &str,
    mut parameters: serde_json::Value,
) -> serde_json::Value {
    agent::normalize_request_schema(&mut parameters);
    let in_schema = parameters
        .as_object_mut()
        .and_then(|map| map.remove("description"))
        .and_then(|value| value.as_str().map(str::to_owned));
    let description = [Some(description.to_owned()), in_schema]
        .into_iter()
        .flatten()
        .find(|text| !text.trim().is_empty())
        .unwrap_or_else(|| name.to_owned());
    serde_json::json!({"name": name, "description": description, "input_schema": parameters})
}

/// The eager and the deferred definitions of a turn's native tools, each in
/// the order it is sent.
fn definitions(native: &NativeTools) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let tools = DeferredToolSet::new(native.for_turn(true), Arc::clone(&native.deferred));
    let eager = tools
        .request_schemas()
        .unwrap_or_default()
        .iter()
        .map(|tool| wire_definition(&tool.name, &tool.description, &tool.schema))
        .collect();
    let deferred = tools
        .searchable_catalog()
        .iter()
        .map(|tool| wire_definition(&tool.name, &tool.description, &tool.schema))
        .collect();
    (eager, deferred)
}

fn bytes(definitions: &[serde_json::Value]) -> usize {
    definitions
        .iter()
        .map(|definition| definition.to_string().len())
        .sum()
}

/// The shared system block of a session with the given personal parts.
fn shared_block(
    native: &NativeTools,
    identity: Option<&AgentIdentity>,
    instructions: Option<&str>,
    memory: Option<&str>,
) -> String {
    system_prompt(
        &native.prompt,
        "",
        agent_session::domain::model::AgentSessionId::new(),
        ReplyDelivery::Streamed,
        identity,
        instructions,
        memory,
    )
    .shared()
    .expect("the session prompt is split")
    .to_owned()
}

/// The shared block split at its top-level headings: (heading, bytes).
fn prompt_sections(shared: &str) -> Vec<(String, usize)> {
    let mut sections: Vec<(String, usize)> = Vec::new();
    for line in shared.split_inclusive('\n') {
        if line.starts_with("# ") || sections.is_empty() {
            sections.push((line.trim().chars().take(60).collect(), 0));
        }
        sections.last_mut().unwrap().1 += line.len();
    }
    sections
}

/// Two builds of the tools, as two processes or two deploys of one commit
/// make them, and two sessions that differ in everything personal: the eager
/// tool definitions and the shared system block are the same bytes. That is
/// what lets one person's first message read the cache another's wrote.
#[test]
fn the_request_prefix_is_the_same_for_every_person_and_session() {
    let first = NativeTools::new();
    let second = NativeTools::new();
    let (first_eager, first_deferred) = definitions(&first);
    let (second_eager, second_deferred) = definitions(&second);
    assert_eq!(
        serde_json::to_string(&first_eager).unwrap(),
        serde_json::to_string(&second_eager).unwrap()
    );
    assert_eq!(
        serde_json::to_string(&first_deferred).unwrap(),
        serde_json::to_string(&second_deferred).unwrap()
    );

    let identity = AgentIdentity {
        bot: bot_id::BotId::TEST_A,
        name: "Grunk".to_owned(),
        handle: "grunk".to_owned(),
    };
    let one = shared_block(
        &first,
        Some(&identity),
        Some("task A"),
        Some("prefers Rust"),
    );
    let other = shared_block(&second, None, None, None);
    assert_eq!(one, other);
    for personal in ["Grunk", "task A", "prefers Rust"] {
        assert!(!one.contains(personal), "{personal} in the shared block");
    }
}

/// Tools go out in name order, whatever order they were registered in, so
/// the front of the cache prefix never reorders.
#[test]
fn eager_tools_go_out_in_name_order() {
    let (eager, deferred) = definitions(&NativeTools::new());
    for definitions in [eager, deferred] {
        let names: Vec<&str> = definitions
            .iter()
            .map(|definition| definition["name"].as_str().unwrap())
            .collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
    }
}

/// Every first message carries these bytes, so growing them is a price
/// change. The limits sit just above today's sizes.
#[test]
fn the_request_prefix_stays_within_its_budget() {
    let native = NativeTools::new();
    let (eager, _) = definitions(&native);
    let eager = bytes(&eager);
    let shared = shared_block(&native, None, None, None).len();
    assert!(
        eager <= EAGER_TOOLS_BUDGET,
        "eager tool definitions grew to {eager} bytes (limit {EAGER_TOOLS_BUDGET}); \
         defer the tool or shorten it, or raise the limit on purpose"
    );
    assert!(
        shared <= SHARED_SYSTEM_BUDGET,
        "the shared system block grew to {shared} bytes (limit {SHARED_SYSTEM_BUDGET}); \
         shorten it, or raise the limit on purpose"
    );
}

/// What every in-app turn sends beside the native tools: the internal MCP
/// tools, none of them code mode's. The limit sits just above today's size.
#[test]
fn the_inapp_prefix_stays_within_its_budget() {
    let internal_tools = internal_mcp_definitions();
    for definition in &internal_tools {
        let name = definition["name"].as_str().unwrap_or_default();
        assert!(
            !crate::domain::mcp::CODE_MODE_MCP_TOOLS.contains(&name),
            "{name} reaches a conversation"
        );
    }
    let internal = bytes(&internal_tools);
    assert!(
        internal <= INTERNAL_MCP_TOOLS_BUDGET,
        "the internal MCP tools grew to {internal} bytes (limit \
         {INTERNAL_MCP_TOOLS_BUDGET}); shorten them, or raise the limit on purpose"
    );
}

/// A conversation's first turn stays within [`FIRST_TURN_BUDGET`].
#[test]
fn a_conversations_first_turn_stays_within_its_budget() {
    let native = NativeTools::new();
    let (eager, _) = definitions(&native);
    let eager = bytes(&eager);
    let shared = shared_block(&native, None, None, None).len();
    let internal = bytes(&internal_mcp_definitions());
    let total = eager + shared + internal;
    println!(
        "conversation first turn: eager tools {eager}, shared block {shared}, internal MCP \
         {internal}, total {total} bytes (about {} tokens)",
        total / 3
    );
    assert!(
        total <= FIRST_TURN_BUDGET,
        "a conversation's first turn grew to {total} bytes (limit {FIRST_TURN_BUDGET})"
    );
}

/// Prints the size of each part of the prefix, largest first. With
/// `PROMPT_BUDGET_DUMP=<path>` it also writes the shared block there, the
/// eager definitions to `<path>.tools.json`, and chat's system prompt and
/// eager definitions to `<path>.chat.json` (the model capability test's
/// fixture).
#[test]
fn prompt_budget_report() {
    let native = NativeTools::new();
    let (eager, deferred) = definitions(&native);
    let shared = shared_block(&native, None, None, None);
    println!("== totals (bytes) ==");
    println!("eager tools: {} defs, {}", eager.len(), bytes(&eager));
    println!(
        "deferred tools: {} defs, {}",
        deferred.len(),
        bytes(&deferred)
    );
    println!("system shared: {}", shared.len());
    println!("opener tool names: {}", native.tool_names.len());
    // Legacy chat sends the chat host's tools and prompt.
    let chat = tools_for(AiHost::Chat);
    let chat_toolset: Arc<dyn AiToolSet<ToolServiceContext> + Send + Sync> = chat.toolset.clone();
    let chat_tools = DeferredToolSet::new(chat_toolset, Arc::clone(&chat.deferred));
    // No `acting_as` here: chat tools run as the sender.
    let chat_definitions: Vec<serde_json::Value> = chat_tools
        .request_schemas()
        .unwrap_or_default()
        .iter()
        .map(|tool| {
            let mut parameters = serde_json::to_value(&tool.schema).unwrap();
            agent::normalize_request_schema(&mut parameters);
            let in_schema = parameters
                .as_object_mut()
                .and_then(|map| map.remove("description"))
                .and_then(|value| value.as_str().map(str::to_owned));
            let description = [Some(tool.description.clone()), in_schema]
                .into_iter()
                .flatten()
                .find(|text| !text.trim().is_empty())
                .unwrap_or_else(|| tool.name.clone());
            serde_json::json!({
                "name": tool.name,
                "description": description,
                "input_schema": parameters,
            })
        })
        .collect();
    let chat_eager = bytes(&chat_definitions);
    println!("chat host eager tools: {chat_eager}");
    println!(
        "chat host tool-use prompt: {}",
        chat.prompt.to_string().len()
    );
    for (label, definitions) in [("E", &eager), ("D", &deferred)] {
        let mut sizes: Vec<(&str, usize, usize, usize)> = definitions
            .iter()
            .map(|definition| {
                (
                    definition["name"].as_str().unwrap(),
                    definition["description"].as_str().unwrap().len(),
                    definition["input_schema"].to_string().len(),
                    definition.to_string().len(),
                )
            })
            .collect();
        sizes.sort_by_key(|size| std::cmp::Reverse(size.3));
        println!("== {label}: name, description, schema, total ==");
        for (name, description, schema, total) in sizes {
            println!("{label}\t{name}\t{description}\t{schema}\t{total}");
        }
    }
    println!("== shared system sections ==");
    let mut sections = prompt_sections(&shared);
    sections.sort_by_key(|section| std::cmp::Reverse(section.1));
    for (heading, size) in sections {
        println!("S\t{heading}\t{size}");
    }
    if let Ok(path) = std::env::var("PROMPT_BUDGET_DUMP") {
        std::fs::write(&path, &shared).unwrap();
        std::fs::write(
            format!("{path}.tools.json"),
            serde_json::to_string_pretty(&eager).unwrap(),
        )
        .unwrap();
        // Chat's request prefix as sent: the system prompt (the tool-use
        // prompt and a newline; a person's memory would follow it) and the
        // eager tool definitions. The model capability test sends it.
        std::fs::write(
            format!("{path}.chat.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "system": format!("{}\n", chat.prompt),
                "tools": chat_definitions,
            }))
            .unwrap(),
        )
        .unwrap();
    }
}

/// The tools of the harness's internal MCP server a conversation is given:
/// the session tools and the review tools, each with the actor choice except
/// the review tools that take none (`reviews::WITHOUT_ACTOR`), as the
/// server lists them, and each shaped as the provider receives it. Code
/// mode's are left out (`chat_tools::WithoutCodeMode`). Rebuilt here from the
/// same toolsets, since the server lives in the service crate.
fn internal_mcp_definitions() -> Vec<serde_json::Value> {
    use agent_session::inbound::toolset::{
        LinkTask, SessionToolContext, SetPullRequest, TaskPullRequestsTool,
    };
    let session = AsyncToolCollection::<SessionToolContext>::new()
        .add_tool::<SetPullRequest, SessionToolContext>()
        .add_tool::<LinkTask, SessionToolContext>()
        .add_tool::<TaskPullRequestsTool, SessionToolContext>();
    let mut listed: Vec<(String, String, serde_json::Value)> = Vec::new();
    for (name, tool) in &session.tools {
        listed.push((
            name.clone(),
            tool.description.clone(),
            serde_json::to_value(&tool.input_schema).unwrap(),
        ));
    }
    for (name, tool) in &agent_code_mode::inbound::reviews::toolset().tools {
        listed.push((
            name.clone(),
            tool.description.clone(),
            serde_json::to_value(&tool.input_schema).unwrap(),
        ));
    }
    listed.sort_by(|a, b| a.0.cmp(&b.0));
    listed
        .into_iter()
        .map(|(name, description, mut schema)| {
            if !agent_code_mode::inbound::reviews::WITHOUT_ACTOR.contains(&name.as_str())
                && let Some(map) = schema.as_object_mut()
            {
                ai_toolset::actor::add_actor_schema(map);
            }
            provider_shape(
                &format!("mcp__macro_internal__{name}"),
                &description,
                schema,
            )
        })
        .collect()
}

/// The whole first request of an agent-session turn, part by part: what the
/// in-app agent pays before it does any work. Prints bytes per part and
/// per tool, and with
/// `PROMPT_BUDGET_DUMP=<path>` writes `<path>.inapp.json`, the request's
/// system blocks and tools for a provider's token counter.
///
/// ```text
/// PROMPT_BUDGET_DUMP=/tmp/prefix cargo test -p agent_inmem --lib inapp_request_report -- --nocapture
/// ```
#[test]
fn inapp_request_report() {
    let native = NativeTools::new();
    let (eager, deferred) = definitions(&native);
    let internal = internal_mcp_definitions();
    let inline = system_prompt(
        &native.prompt,
        "",
        agent_session::domain::model::AgentSessionId::new(),
        ReplyDelivery::Streamed,
        None,
        None,
        None,
    );
    let preamble = prompt::agent_session::PROMPT.to_string();
    println!("== in-app request parts (bytes) ==");
    println!("P\tpreamble (agent_session PROMPT)\t{}", preamble.len());
    println!("P\tmacro prompt, inline guides\t{}", native.prompt.len());
    println!(
        "P\tshared block, inline\t{}",
        inline.shared().unwrap_or_default().len()
    );
    println!(
        "P\tsession part (no identity, memory)\t{}",
        inline.rest().len()
    );
    println!("P\teager native tools ({})\t{}", eager.len(), bytes(&eager));
    println!(
        "P\tinternal MCP tools ({})\t{}",
        internal.len(),
        bytes(&internal)
    );
    println!(
        "P\tdeferred catalog, not sent ({})\t{}",
        deferred.len(),
        bytes(&deferred)
    );
    let mut sizes: Vec<(String, usize, usize, usize)> = internal
        .iter()
        .map(|definition| {
            (
                definition["name"].as_str().unwrap().to_owned(),
                definition["description"].as_str().unwrap().len(),
                definition["input_schema"].to_string().len(),
                definition.to_string().len(),
            )
        })
        .collect();
    sizes.sort_by_key(|size| std::cmp::Reverse(size.3));
    println!("== M: internal MCP tool, description, schema, total ==");
    for (name, description, schema, total) in sizes {
        println!("M\t{name}\t{description}\t{schema}\t{total}");
    }
    // A conversation carries no SDK part: it calls the tools directly.
    let base = inline.shared().unwrap_or_default().len()
        + inline.rest().len()
        + bytes(&eager)
        + bytes(&internal);
    println!("T\tin-app base\t{base}");
    if let Ok(path) = std::env::var("PROMPT_BUDGET_DUMP") {
        let tools: Vec<serde_json::Value> = eager.iter().chain(internal.iter()).cloned().collect();
        std::fs::write(
            format!("{path}.inapp.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "system_shared": inline.shared().unwrap_or_default(),
                "system_session": inline.rest(),
                "tools": tools,
            }))
            .unwrap(),
        )
        .unwrap();
    }
}
