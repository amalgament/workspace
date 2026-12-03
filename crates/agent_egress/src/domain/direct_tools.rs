//! The direct tool surface for an opencode chat runner (experiment, off by
//! default): a small starter set of Macro's public MCP tools, plus three
//! meta-tools that reach every other public tool by intent.
//!
//! - `SearchTools` finds tools by what the person wants done;
//! - `DescribeTool` gives one tool's full description and input schema;
//! - `CallTool` runs any public tool by name, with that schema's arguments.
//!
//! opencode lists each MCP server once, at boot (2.3.2, checked locally
//! 2026-11-23), so a schema cannot be loaded into its tool list mid-turn.
//! The meta-tools are how a model reaches a tool its listing left out. The
//! catalog searched is the public server's own listing, the one an outside
//! MCP client is given, so there is one source of tools.
//!
//! `CallTool` is unwrapped by the egress into an ordinary `tools/call` of
//! the named tool before any check runs, so the actor, approval, delete,
//! Ask first and turn checks see the real tool, exactly as for a client that
//! listed it.

#[cfg(test)]
mod test;

use serde_json::{Value, json};

/// The meta-tool that searches the catalog.
pub const SEARCH_TOOLS: &str = "SearchTools";
/// The meta-tool that describes one tool.
pub const DESCRIBE_TOOL: &str = "DescribeTool";
/// The meta-tool that calls any public tool by name.
pub const CALL_TOOL: &str = "CallTool";

/// Every meta-tool's name.
pub const META_TOOLS: [&str; 3] = [SEARCH_TOOLS, DESCRIBE_TOOL, CALL_TOOL];

/// Code mode's tools, on any server. No direct caller (a chat runner, the
/// sandboxed coder) has code mode: these are never listed, searched,
/// described or called for one, whatever the deployment offers.
pub const CODE_MODE_TOOLS: [&str; 3] = ["ExecuteCode", "DescribeCodeTools", "ReadCodeDocs"];

/// Whether `name` is one of [`CODE_MODE_TOOLS`], however it is cased or
/// spaced.
#[must_use]
pub fn is_code_mode(name: &str) -> bool {
    let name = name.trim();
    CODE_MODE_TOOLS
        .iter()
        .any(|code| code.eq_ignore_ascii_case(name))
}

/// What a direct caller is told when it asks for code mode.
#[must_use]
pub fn code_mode_refusal(name: &str) -> String {
    format!(
        "{} is not available here. Use the workspace tools directly: find one with SearchTools.",
        name.trim()
    )
}

/// The public tools a direct runner is listed with their full schemas, so
/// the commonest work needs no search: finding and reading items, databases
/// (a table, list or tracker of records is a database, created and changed
/// with SQL), documents, and Macro's help about itself. Every name is a tool
/// of the public MCP server; the harness's tests pin that and the listing's
/// size. Apps, dashboards, CRM, email, calendars, routines and the rest are
/// one `SearchTools` away.
pub const DIRECT_STARTER_TOOLS: &[&str] = &[
    "ContentSearch",
    "NameSearch",
    "ListEntities",
    "ReadContent",
    "QueryDatabase",
    "DescribeDatabase",
    "CreateDocument",
    "ReplaceDocumentContent",
    "SelfKnowledge",
];

/// How many results a search returns when the model names no limit.
const DEFAULT_RESULTS: usize = 8;
/// The most results one search returns.
const MAX_RESULTS: usize = 20;
/// The longest summary a search result carries, in characters.
const SUMMARY_CHARS: usize = 220;

/// The score a tool asked for by its exact name gets on top of its words,
/// more than any query's words can give another tool.
const EXACT_NAME: usize = 1_000;

/// The three meta-tools' definitions, as a `tools/list` answer lists them.
#[must_use]
pub fn meta_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": SEARCH_TOOLS,
            "description": "Find workspace tools by what you want to do, in plain words \
                (\"create an app\", \"list CRM companies\", \"send an email\"). Returns tool \
                names with one-line summaries. Then call DescribeTool for the one you need, \
                and CallTool to run it. Tools you were listed directly need no search.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "What you want to do."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_RESULTS,
                        "description": "How many tools to return (default 8)."},
                },
                "required": ["query"],
            },
        }),
        json!({
            "name": DESCRIBE_TOOL,
            "description": "The full description and input schema of one workspace tool \
                SearchTools found. Read it before calling the tool with CallTool.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "The tool's exact name."},
                },
                "required": ["name"],
            },
        }),
        json!({
            "name": CALL_TOOL,
            "description": "Run one workspace tool by name with the arguments its \
                DescribeTool schema asks for. Runs exactly as calling the tool directly: \
                the same approvals and refusals apply. A refusal or a held approval is \
                final for this turn.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "The tool's exact name."},
                    "arguments": {"type": "object",
                        "description": "The tool's arguments, as its schema describes them."},
                },
                "required": ["name", "arguments"],
            },
        }),
    ]
}

/// The tools in `catalog` that best match `query`, best first, at most
/// `limit` (default [`DEFAULT_RESULTS`], at most [`MAX_RESULTS`]), as the
/// text a `SearchTools` call answers with.
///
/// Tools are ranked by [`score`]: query words in the name (split at its
/// capitals, `CreateDatabase` is `create database`) count most, then in the
/// description's first sentence, then in the rest. A few plain words count
/// as the words tools use (`password` as `connection` and `login`). Ties
/// keep the catalog's order.
#[must_use]
pub fn search(catalog: &[Value], query: &str, limit: Option<u64>) -> String {
    let limit = limit
        .and_then(|limit| usize::try_from(limit).ok())
        .unwrap_or(DEFAULT_RESULTS)
        .clamp(1, MAX_RESULTS);
    let words = query_words(query);
    let mut scored: Vec<(usize, &Value)> = catalog
        .iter()
        .filter(|tool| !META_TOOLS.contains(&name(tool)) && !is_code_mode(name(tool)))
        .map(|tool| {
            // A tool asked for by its exact name comes first.
            let exact = name(tool).eq_ignore_ascii_case(query.trim());
            (
                score(tool, &words) + if exact { EXACT_NAME } else { 0 },
                tool,
            )
        })
        .filter(|(score, _)| *score > 0)
        .collect();
    scored.sort_by(|left, right| right.0.cmp(&left.0));
    if scored.is_empty() {
        return format!(
            "No workspace tool matched \"{}\". Try other words for what you want done.",
            query.trim()
        );
    }
    let mut lines: Vec<String> = scored
        .into_iter()
        .take(limit)
        .map(|(_, tool)| format!("- {}: {}", name(tool), summary(tool)))
        .collect();
    lines.push(
        "Call DescribeTool with one of these names for its arguments, then CallTool to run it."
            .to_owned(),
    );
    lines.join("\n")
}

/// The text a `DescribeTool` call on `wanted` answers with: the tool's
/// name, description and input schema as JSON, or `None` when `catalog`
/// has no tool by that name.
#[must_use]
pub fn describe(catalog: &[Value], wanted: &str) -> Option<String> {
    let wanted = wanted.trim();
    let tool = catalog.iter().find(|tool| {
        name(tool) == wanted && !META_TOOLS.contains(&wanted) && !is_code_mode(wanted)
    })?;
    let described = json!({
        "name": name(tool),
        "description": tool["description"],
        "inputSchema": tool["inputSchema"],
        "next": "Call it now with CallTool, filling in `exampleCall`'s arguments; do not describe it again.",
        "exampleCall": {"name": name(tool), "arguments": example_call(tool)},
    });
    serde_json::to_string_pretty(&described).ok()
}

/// An example of `tool`'s arguments: the first JSON object its description
/// gives in a json code block (a complete call its authors wrote), else one
/// built from its schema with every required argument filled in.
#[must_use]
pub fn example_call(tool: &Value) -> Value {
    const FENCE: &str = "```json";
    const CLOSE: &str = "```";
    let description = tool["description"].as_str().unwrap_or_default();
    if let Some(start) = description.find(FENCE)
        && let Some(rest) = description.get(start + FENCE.len()..)
        && let Some(end) = rest.find(CLOSE)
        && let Some(body) = rest.get(..end)
        && let Ok(example @ Value::Object(_)) = serde_json::from_str::<Value>(body.trim())
    {
        return example;
    }
    example_of(&tool["inputSchema"], 0)
}

/// A value of `schema`'s shape: an object with its required properties, the
/// first of an enum, a placeholder string, one, false or an empty list.
fn example_of(schema: &Value, depth: u8) -> Value {
    if let Some(first) = schema["enum"].as_array().and_then(|values| values.first()) {
        return first.clone();
    }
    if depth > 4 {
        return Value::Null;
    }
    match schema["type"].as_str() {
        Some("object") | None if schema["properties"].is_object() => {
            let mut example = serde_json::Map::new();
            for required in schema["required"].as_array().into_iter().flatten() {
                if let Some(key) = required.as_str() {
                    example.insert(
                        key.to_owned(),
                        example_of(&schema["properties"][key], depth + 1),
                    );
                }
            }
            Value::Object(example)
        }
        Some("integer" | "number") => json!(1),
        Some("boolean") => json!(false),
        Some("array") => json!([]),
        Some("object") => json!({}),
        _ => Value::String("...".to_owned()),
    }
}

/// What a `CallTool` call asks for: the tool's name and its arguments.
#[derive(Debug, Clone, PartialEq)]
pub struct UnwrappedCall {
    /// The public tool to call.
    pub name: String,
    /// Its arguments.
    pub arguments: Value,
}

/// The tool and arguments a `CallTool` call's `arguments` name, or the text
/// the call is answered with when they name none or a meta-tool. A missing
/// `arguments` is an empty object (a tool that takes none); arguments given
/// as a JSON string, as weaker models sometimes send them, are parsed.
pub fn unwrap_call(arguments: &Value) -> Result<UnwrappedCall, String> {
    let name = arguments["name"]
        .as_str()
        .map(str::trim)
        .unwrap_or_default();
    if name.is_empty() {
        return Err("CallTool needs the tool's exact name in `name`.".to_owned());
    }
    if META_TOOLS.contains(&name) {
        return Err(format!("{name} is called directly, not through CallTool."));
    }
    if is_code_mode(name) {
        return Err(code_mode_refusal(name));
    }
    let inner = match &arguments["arguments"] {
        Value::Null => json!({}),
        Value::Object(_) => arguments["arguments"].clone(),
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(parsed @ Value::Object(_)) => parsed,
            _ => {
                return Err(format!(
                    "CallTool's `arguments` must be an object of {name}'s arguments."
                ));
            }
        },
        _ => {
            return Err(format!(
                "CallTool's `arguments` must be an object of {name}'s arguments."
            ));
        }
    };
    Ok(UnwrappedCall {
        name: name.to_owned(),
        arguments: inner,
    })
}

/// A listed tool's name; empty when it has none.
fn name(tool: &Value) -> &str {
    tool["name"].as_str().unwrap_or_default()
}

/// Words a query is matched on: lowercased, two letters or more, without
/// the commonest filler words, a tool name split at its words
/// (`CreateDatabase` is `create database`), with a few plain words mapped
/// to the words tools use for them.
fn query_words(query: &str) -> Vec<String> {
    const FILLER: [&str; 24] = [
        "a", "an", "the", "to", "of", "for", "in", "on", "my", "me", "and", "or", "with", "from",
        "some", "new", "is", "are", "be", "it", "this", "that", "which", "what",
    ];
    let mut words: Vec<String> = Vec::new();
    for word in query
        .split(|character: char| !character.is_alphanumeric())
        .flat_map(camel_parts)
        .map(|word| word.to_lowercase())
        .filter(|word| word.len() >= 2 && !FILLER.contains(&word.as_str()))
    {
        let word = stem(&word);
        for synonym in synonyms(&word) {
            if !words.iter().any(|known| known == synonym) {
                words.push((*synonym).to_owned());
            }
        }
        if !words.contains(&word) {
            words.push(word);
        }
    }
    words
}

/// `word` split where a lowercase letter or digit meets a capital:
/// `CreateDatabase` is `Create`, `Database`; `API` and `apps` stay whole.
fn camel_parts(word: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut previous: Option<char> = None;
    for (index, character) in word.char_indices() {
        if character.is_uppercase()
            && previous.is_some_and(|before| before.is_lowercase() || before.is_ascii_digit())
        {
            parts.push(&word[start..index]);
            start = index;
        }
        previous = Some(character);
    }
    parts.push(&word[start..]);
    parts
}

/// The words tools use for a plain word a person might search with.
fn synonyms(word: &str) -> &'static [&'static str] {
    match word {
        "username" | "password" | "login" | "signin" | "sign" | "credential" | "api" => {
            &["connection", "login"]
        }
        "connect" | "integration" | "integrate" => &["connection"],
        "table" | "spreadsheet" | "tracker" | "sheet" | "record" | "row" => &["database"],
        "mail" | "inbox" => &["email"],
        "meeting" | "schedule" => &["calendar", "event"],
        "screen" | "tool" => &["app"],
        "chart" | "report" | "kpi" => &["dashboard"],
        "company" | "client" | "customer" | "lead" => &["crm"],
        "automation" | "recurring" | "every" => &["routine"],
        _ => &[],
    }
}

/// A word without a plural `s` or a past `ed`, so "databases" matches
/// "database" and "connected" matches "connect".
fn stem(word: &str) -> String {
    if let Some(stem) = word.strip_suffix("ed")
        && stem.len() >= 4
    {
        return stem.to_owned();
    }
    match word.strip_suffix('s') {
        Some(stem) if stem.len() >= 3 && !stem.ends_with('s') => stem.to_owned(),
        _ => word.to_owned(),
    }
}

/// `name` split at its capitals and lowercased: `CreateDatabase` is
/// `["create", "database"]`.
fn name_words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    for character in name.chars() {
        if character.is_uppercase() && !current.is_empty() {
            words.push(stem(&current.to_lowercase()));
            current.clear();
        }
        current.push(character);
    }
    if !current.is_empty() {
        words.push(stem(&current.to_lowercase()));
    }
    words
}

/// A tool's score for `words`: per word, three points when the name holds
/// it (two when a name part and the word share a stem of four letters or
/// more, `connect` and `connection`), two when the description's first
/// sentence holds it and one when the rest does.
fn score(tool: &Value, words: &[String]) -> usize {
    let names = name_words(name(tool));
    let description = tool["description"]
        .as_str()
        .unwrap_or_default()
        .to_lowercase();
    let first = first_sentence(&description).to_owned();
    words
        .iter()
        .map(|word| {
            let in_name = if names.iter().any(|part| part == word) {
                3
            } else if names.iter().any(|part| shares_stem(part, word)) {
                2
            } else {
                0
            };
            let in_description = if first.contains(word.as_str()) {
                2
            } else {
                usize::from(description.contains(word.as_str()))
            };
            in_name + in_description
        })
        .sum()
}

/// Whether one word starts the other and the shorter has four letters or
/// more.
fn shares_stem(part: &str, word: &str) -> bool {
    let (short, long) = if part.len() <= word.len() {
        (part, word)
    } else {
        (word, part)
    };
    short.len() >= 4 && long.starts_with(short)
}

/// A description's first sentence or line.
fn first_sentence(description: &str) -> &str {
    let first_line = description.lines().next().unwrap_or_default();
    first_line
        .find(". ")
        .and_then(|end| first_line.get(..=end))
        .unwrap_or(first_line)
}

/// A tool's first sentence or line, at most [`SUMMARY_CHARS`] characters.
fn summary(tool: &Value) -> String {
    let first = first_sentence(tool["description"].as_str().unwrap_or_default().trim());
    let mut summary: String = first.chars().take(SUMMARY_CHARS).collect();
    if first.chars().count() > SUMMARY_CHARS {
        summary.push_str("...");
    }
    summary
}
