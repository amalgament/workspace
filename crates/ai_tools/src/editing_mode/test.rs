//! The tool list, the eager set, the descriptions and the prompt in each of
//! the three AI editing states, on every host and in code mode.

use super::*;
use crate::{AiHost, DeferredToolSet, ToolSetWithPrompt, tools_for_inner};
use ai_toolset::ToolSet;
use std::collections::BTreeSet;

const HOSTS: [AiHost; 4] = [
    AiHost::Chat,
    AiHost::AgentSession,
    AiHost::ChannelBot,
    AiHost::Mcp,
];
/// Hosts whose model loads deferred tools with tool search.
const TOOL_SEARCH_HOSTS: [AiHost; 3] = [AiHost::Chat, AiHost::AgentSession, AiHost::ChannelBot];

/// The toolset a host is given in `mode`, with every other capability on.
fn build(mode: AiEditingMode, host: AiHost, code_mode: bool) -> ToolSetWithPrompt {
    with_ai_editing_mode(mode, || {
        tools_for_inner(host, code_mode, true, true, true, true, true, true, true)
    })
}

/// Every assembly a model can be given: each host, and code mode.
fn assemblies() -> Vec<(String, AiHost, bool)> {
    let mut all: Vec<(String, AiHost, bool)> = HOSTS
        .iter()
        .map(|host| (format!("{host:?}"), *host, false))
        .collect();
    all.push(("code mode".to_owned(), AiHost::AgentSession, true));
    all
}

fn offered_names(tools: &ToolSetWithPrompt) -> BTreeSet<String> {
    tools.toolset.tools.keys().cloned().collect()
}

/// The tools whose schemas go out with every request.
fn eager_names(tools: &ToolSetWithPrompt) -> BTreeSet<String> {
    DeferredToolSet::new(tools.toolset.clone(), tools.deferred.clone())
        .request_schemas()
        .unwrap_or_default()
        .into_iter()
        .map(|schema| schema.name)
        .collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// The tools `mode` takes out.
fn withheld(mode: AiEditingMode) -> BTreeSet<String> {
    MODEL_EDIT_TOOLS
        .iter()
        .chain(MECHANICAL_WORKER_TOOLS)
        .filter(|name| !offered(mode, name))
        .map(|name| (*name).to_owned())
        .collect()
}

/// Whether `text` names the tool `name` as a whole word.
fn names_tool(text: &str, name: &str) -> bool {
    text.match_indices(name).any(|(start, _)| {
        let before = text[..start].chars().next_back();
        let after = text[start + name.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

#[test]
fn the_three_states_withhold_exactly_these_tools() {
    assert_eq!(
        withheld(AiEditingMode::Off),
        set(&[
            "ApplyCanvasEdits",
            "CalculateSpreadsheet",
            "CommentOnText",
            "EditCanvas",
            "EditDocument",
            "EditForm",
            "EditSpreadsheet",
            "EditWordDocument",
            "ReadCanvas",
            "ReadSpreadsheet",
            "ReadWordDocument",
            "RenderCanvas",
        ])
    );
    assert_eq!(
        withheld(AiEditingMode::Mechanical),
        set(&["EditCanvas", "EditDocument"])
    );
    assert_eq!(withheld(AiEditingMode::Full), BTreeSet::new());
}

#[test]
fn every_withheld_name_is_a_real_tool_on_every_host() {
    // A renamed tool would otherwise stay offered under its new name.
    for host in HOSTS {
        let full = offered_names(&build(AiEditingMode::Full, host, false));
        for name in withheld(AiEditingMode::Off) {
            assert!(full.contains(&name), "{host:?} has no {name}");
        }
        assert!(full.contains(REPLACE_DOCUMENT_CONTENT), "{host:?}");
    }
}

#[test]
fn each_state_offers_the_full_tool_list_less_exactly_what_it_withholds() {
    for (label, host, code_mode) in assemblies() {
        let full = offered_names(&build(AiEditingMode::Full, host, code_mode));
        for mode in AiEditingMode::ALL {
            let offered = offered_names(&build(mode, host, code_mode));
            let expected: BTreeSet<String> = full.difference(&withheld(mode)).cloned().collect();
            assert_eq!(offered, expected, "{label} in {mode:?}");
            for name in withheld(mode) {
                assert!(
                    !offered.contains(&name),
                    "{label} in {mode:?} offers {name}"
                );
            }
        }
    }
}

#[test]
fn off_offers_no_editing_worker_tool_and_mechanical_only_the_mechanical_ones() {
    for (label, host, code_mode) in assemblies() {
        let off = offered_names(&build(AiEditingMode::Off, host, code_mode));
        let mechanical = offered_names(&build(AiEditingMode::Mechanical, host, code_mode));
        let full = offered_names(&build(AiEditingMode::Full, host, code_mode));
        for name in MODEL_EDIT_TOOLS {
            assert!(!off.contains(*name), "{label}: off offers {name}");
            assert!(
                !mechanical.contains(*name),
                "{label}: mechanical offers {name}"
            );
            // Code mode reaches these through its SDK, in every state.
            assert_eq!(full.contains(*name), !code_mode, "{label}: {name}");
        }
        for name in MECHANICAL_WORKER_TOOLS {
            assert!(!off.contains(*name), "{label}: off offers {name}");
            // Code mode reaches two of these through its SDK instead, in
            // every state; whatever full offers directly, mechanical does too.
            assert_eq!(
                mechanical.contains(*name),
                full.contains(*name),
                "{label}: {name}"
            );
        }
        // The tools that do the same work with no worker stay in every state
        // (code mode reaches some through its SDK instead, in every state).
        for name in [
            "CreateDocument",
            "ReadContent",
            REPLACE_DOCUMENT_CONTENT,
            "ReadPresentation",
            "EditPresentation",
        ] {
            for (mode, offered) in [("off", &off), ("mechanical", &mechanical)] {
                assert_eq!(
                    offered.contains(name),
                    full.contains(name),
                    "{label}: {mode} and {name}"
                );
            }
        }
        // Code mode creates documents through its SDK, in every state.
        assert_eq!(off.contains("CreateDocument"), !code_mode, "{label}");
        assert!(
            off.contains(REPLACE_DOCUMENT_CONTENT),
            "{label}: off lost {REPLACE_DOCUMENT_CONTENT}"
        );
    }
    // Outside code mode all ten mechanical tools are direct tools.
    for host in HOSTS {
        let mechanical = offered_names(&build(AiEditingMode::Mechanical, host, false));
        for name in MECHANICAL_WORKER_TOOLS {
            assert!(
                mechanical.contains(*name),
                "{host:?} mechanical lost {name}"
            );
        }
    }
}

#[test]
fn replace_document_content_is_eager_wherever_edit_document_is_not_offered() {
    let mut assemblies: Vec<(String, AiHost, bool)> = TOOL_SEARCH_HOSTS
        .iter()
        .map(|host| (format!("{host:?}"), *host, false))
        .collect();
    assemblies.push(("code mode".to_owned(), AiHost::AgentSession, true));
    for (label, host, code_mode) in assemblies {
        let full = eager_names(&build(AiEditingMode::Full, host, code_mode));
        // Code mode edits markdown through its SDK, so it has no direct
        // EditDocument; where the model edit is off, the direct whole-body
        // write is eager there too.
        assert_eq!(full.contains(EDIT_DOCUMENT), !code_mode, "{label}");
        assert!(!full.contains(REPLACE_DOCUMENT_CONTENT), "{label}");
        // The eager set is the listed one and nothing else: an agent
        // session's own starter set, every other host's shared one.
        let listed: BTreeSet<String> = if host == AiHost::AgentSession && !code_mode {
            set(crate::AGENT_SESSION_EAGER_TOOLS)
        } else {
            set(crate::EAGER_TOOLS)
        };
        let extra: BTreeSet<String> = full.difference(&listed).cloned().collect();
        let allowed_extra = if host == AiHost::Chat {
            // Chat adds its paging tool after deferral.
            set(&["ReadToolResult"])
        } else {
            BTreeSet::new()
        };
        assert_eq!(extra, allowed_extra, "{label}");

        let mut swapped = full.clone();
        swapped.remove(EDIT_DOCUMENT);
        swapped.insert(REPLACE_DOCUMENT_CONTENT.to_owned());
        for mode in [AiEditingMode::Off, AiEditingMode::Mechanical] {
            let tools = build(mode, host, code_mode);
            assert_eq!(eager_names(&tools), swapped, "{label} in {mode:?}");
            assert!(
                tools
                    .deferred
                    .iter()
                    .all(|tool| tool.name != REPLACE_DOCUMENT_CONTENT),
                "{label} in {mode:?} defers the markdown edit tool"
            );
        }
    }
}

#[test]
fn a_host_without_tool_search_sends_every_offered_schema_in_every_state() {
    for mode in AiEditingMode::ALL {
        let tools = build(mode, AiHost::Mcp, false);
        assert!(tools.deferred.is_empty(), "{mode:?}");
        assert_eq!(eager_names(&tools), offered_names(&tools), "{mode:?}");
        assert_eq!(
            eager_names(&tools).contains(EDIT_DOCUMENT),
            mode == AiEditingMode::Full,
            "{mode:?}"
        );
        assert!(
            eager_names(&tools).contains(REPLACE_DOCUMENT_CONTENT),
            "{mode:?}"
        );
    }
}

#[test]
fn the_eager_list_swaps_only_the_markdown_edit_tool() {
    assert_eq!(eager_tools(AiEditingMode::Full), crate::EAGER_TOOLS);
    for mode in [AiEditingMode::Off, AiEditingMode::Mechanical] {
        let eager = eager_tools(mode);
        assert_eq!(eager.len(), crate::EAGER_TOOLS.len());
        for (name, upstream) in eager.iter().zip(crate::EAGER_TOOLS) {
            if *upstream == EDIT_DOCUMENT {
                assert_eq!(*name, REPLACE_DOCUMENT_CONTENT);
            } else {
                assert_eq!(name, upstream);
            }
        }
    }
}

/// The eager schemas stay inside the per-request budget `crate::test` pins
/// for the upstream set (`MAX_EAGER_SCHEMA_CHARS`), in every state. Never
/// raise the number: bring the eager set back under it.
#[test]
fn the_eager_schemas_stay_within_budget_in_every_state() {
    for mode in AiEditingMode::ALL {
        for host in [AiHost::Chat, AiHost::AgentSession] {
            let tools = build(mode, host, false);
            let chars: usize = DeferredToolSet::new(tools.toolset.clone(), tools.deferred.clone())
                .request_schemas()
                .unwrap_or_default()
                .iter()
                .map(|schema| schema.schema.as_value().to_string().len())
                .sum();
            assert!(chars <= 80_000, "{host:?} in {mode:?} sends {chars}");
        }
    }
}

/// A state that withholds tools sends no more schema text on every request
/// than the full state does, beyond the swap of `EditDocument` for
/// `ReplaceDocumentContent`.
#[test]
fn a_state_that_withholds_tools_sends_no_more_schema_text_than_full() {
    let eager_chars = |mode, host| -> usize {
        let tools = build(mode, host, false);
        DeferredToolSet::new(tools.toolset.clone(), tools.deferred.clone())
            .request_schemas()
            .unwrap_or_default()
            .iter()
            .map(|schema| schema.schema.as_value().to_string().len())
            .sum()
    };
    for host in [AiHost::Chat, AiHost::AgentSession] {
        let full = eager_chars(AiEditingMode::Full, host);
        for mode in [AiEditingMode::Off, AiEditingMode::Mechanical] {
            let chars = eager_chars(mode, host);
            assert!(
                chars <= full + 2_000,
                "{host:?} in {mode:?} sends {chars}, full sends {full}"
            );
        }
    }
}

#[test]
fn nothing_a_model_reads_names_a_withheld_tool() {
    let mut named: BTreeSet<String> = BTreeSet::new();
    for mode in [AiEditingMode::Off, AiEditingMode::Mechanical] {
        for (label, host, code_mode) in assemblies() {
            let tools = build(mode, host, code_mode);
            let prompt = tools.prompt.to_string();
            for name in withheld(mode) {
                if names_tool(&prompt, &name) {
                    let line = prompt
                        .lines()
                        .find(|line| names_tool(line, &name))
                        .unwrap_or_default();
                    let start: String = line.chars().take(120).collect();
                    named.insert(format!(
                        "{label} in {mode:?}: the prompt names {name}: {start}"
                    ));
                }
                for tool in tools.toolset.tools.values() {
                    if names_tool(&tool.description, &name) {
                        named.insert(format!("{mode:?}: {} describes {name}", tool.name));
                    }
                    let schema = serde_json::Value::Object(tool.input_schema.clone()).to_string();
                    if names_tool(&schema, &name) {
                        named.insert(format!("{mode:?}: {}'s schema names {name}", tool.name));
                    }
                }
                for tool in tools.deferred.iter() {
                    if names_tool(&tool.description, &name) {
                        named.insert(format!(
                            "{mode:?}: the catalog entry {} names {name}",
                            tool.name
                        ));
                    }
                }
            }
        }
    }
    assert!(named.is_empty(), "{named:#?}");
}

#[test]
fn every_rewording_still_matches_the_description_it_rewords() {
    // A description reworded upstream would otherwise keep its stale phrase.
    let full = build(AiEditingMode::Full, AiHost::AgentSession, false);
    for rewording in WITHOUT_MODEL_EDITS.iter().chain(WITHOUT_WORKER) {
        let tool = &full.toolset.tools[rewording.tool];
        // schemars repeats the description at the top of the input schema.
        assert_eq!(
            tool.input_schema["description"].as_str(),
            Some(tool.description.as_str()),
            "{}",
            rewording.tool
        );
        assert_eq!(
            tool.description.matches(rewording.from).count(),
            1,
            "{}: {}",
            rewording.tool,
            rewording.from
        );
    }
    let create = &full.toolset.tools["CreateDocument"];
    for (property, _) in CREATE_DOCUMENT_PROPERTIES_WITHOUT_WORKER {
        assert!(
            create.input_schema["properties"][*property]["description"].is_string(),
            "{property}"
        );
    }
}

#[test]
fn create_document_advertises_native_kinds_only_where_they_can_be_filled() {
    let describe = |mode| {
        let tools = build(mode, AiHost::AgentSession, false);
        let tool = &tools.toolset.tools["CreateDocument"];
        (
            tool.description.clone(),
            serde_json::Value::Object(tool.input_schema.clone()).to_string(),
        )
    };
    let (off, off_schema) = describe(AiEditingMode::Off);
    assert!(off.starts_with("Create a plaintext document with link sharing off."));
    assert!(off.ends_with(NO_NATIVE_KINDS));
    assert!(off.contains("use UpdateSharing for other requested sharing."));
    assert!(off.contains("keep tabular data in a database"));
    for text in [&off, &off_schema] {
        assert!(!text.contains("native"), "{text}");
        assert!(!text.contains("workbook"), "{text}");
        assert!(!text.contains("fileExtension spreadsheet"), "{text}");
        assert!(!text.contains("fileExtension canvas"), "{text}");
    }
    // The call still takes the same arguments.
    for property in [
        "documentName",
        "fileContent",
        "fileExtension",
        "isTask",
        "projectId",
    ] {
        assert!(off_schema.contains(property), "{property}");
    }

    let (mechanical, mechanical_schema) = describe(AiEditingMode::Mechanical);
    assert!(mechanical.contains("native spreadsheet or canvas"));
    assert!(mechanical.contains("then ReadSpreadsheet and EditSpreadsheet"));
    assert!(mechanical.contains("then ReadCanvas and ApplyCanvasEdits."));

    let (full, full_schema) = describe(AiEditingMode::Full);
    assert!(full.contains("then ReadCanvas and EditCanvas."));
    // Only the description differs from full: the arguments read the same.
    assert!(!mechanical_schema.contains("EditCanvas"));
    assert_eq!(
        mechanical_schema.replace(
            "ReadCanvas and ApplyCanvasEdits.",
            "ReadCanvas and EditCanvas."
        ),
        full_schema
    );
    assert_ne!(off_schema, full_schema);
}

#[test]
fn the_prompt_sends_markdown_edits_to_replace_document_content() {
    for mode in [AiEditingMode::Off, AiEditingMode::Mechanical] {
        for (label, host, code_mode) in assemblies() {
            let prompt = build(mode, host, code_mode).prompt.to_string();
            assert!(
                prompt.contains(
                    "send its complete new body to `ReplaceDocumentContent`, unchanged parts included"
                ),
                "{label} in {mode:?}"
            );
        }
    }
    let off = build(AiEditingMode::Off, AiHost::Chat, false)
        .prompt
        .to_string();
    assert!(off.contains("Spreadsheets and canvases cannot be created, read or edited"));
    let mechanical = build(AiEditingMode::Mechanical, AiHost::Chat, false)
        .prompt
        .to_string();
    assert!(!mechanical.contains("cannot be created, read or edited"));
}

#[test]
fn the_full_state_is_what_every_capability_gives() {
    for (label, host, code_mode) in assemblies() {
        let full = build(AiEditingMode::Full, host, code_mode);
        let prompt = full.prompt.to_string();
        assert!(prompt.contains("EditDocument"), "{label}");
        assert!(!prompt.contains("send its complete new body"), "{label}");
        if !code_mode {
            // Schema generation runs as the full state whatever the process
            // is set to.
            let all = with_ai_editing_mode(AiEditingMode::Off, || {
                crate::tools_for_all_capabilities(host)
            });
            assert_eq!(offered_names(&all), offered_names(&full), "{label}");
            assert_eq!(all.prompt.to_string(), prompt, "{label}");
            for (name, tool) in &full.toolset.tools {
                assert_eq!(
                    all.toolset.tools[name].description, tool.description,
                    "{label}: {name}"
                );
            }
        }
    }
}

#[test]
fn guidance_for_other_surfaces_follows_the_state() {
    let text = "Use EditDocument to edit existing documents.";
    assert_eq!(guidance_for(AiEditingMode::Full, text), text);
    for mode in [AiEditingMode::Off, AiEditingMode::Mechanical] {
        let guidance = guidance_for(mode, text);
        assert!(guidance.starts_with("Use ReplaceDocumentContent to edit existing documents."));
        assert!(!guidance.contains("EditDocument"));
    }
}

#[test]
fn the_code_tool_description_offers_only_the_edits_the_host_runs() {
    let tools = agent_code_mode::inbound::toolset::toolset();
    let execute = &tools.tools["ExecuteCode"].description;
    assert_eq!(execute.matches(CODE_TOOL_MODEL_EDIT.0).count(), 1);
    assert_eq!(execute.matches(CODE_TOOL_WORKER_KINDS).count(), 1);
    assert_eq!(
        &code_tool_description(AiEditingMode::Full, execute),
        execute
    );
    for mode in [AiEditingMode::Off, AiEditingMode::Mechanical] {
        let reworded = code_tool_description(mode, execute);
        assert!(reworded.contains(CODE_TOOL_MODEL_EDIT.1), "{mode:?}");
        assert!(!reworded.contains("in place with the SDK document edit(instructions) method"));
        for name in MODEL_EDIT_TOOLS {
            assert!(!names_tool(&reworded, name), "{mode:?}: {name}");
        }
    }
    let mechanical = code_tool_description(AiEditingMode::Mechanical, execute);
    assert!(mechanical.contains(CODE_TOOL_WORKER_KINDS));
    let off = code_tool_description(AiEditingMode::Off, execute);
    assert!(!off.contains("document.canvas()"));
    assert!(!off.contains("macro.documents.spreadsheet("));
}

/// The table rule (crates/prompt/AGENTS.md, Tool contracts) lives in the
/// SDK's database and document guidance. Every host that gets that guidance
/// reads the rule with its carve-outs, word for word, and none is told to
/// load a tool by it (hosts that defer nothing have no `LoadTools`).
#[test]
fn a_table_of_records_is_a_database_but_a_table_in_a_document_is_not() {
    const RULE: &str = "A request to create a table, list, tracker, log or roster of records means a \
         database: `QueryDatabase` with `CREATE DATABASE`, or `CREATE TABLE` when the user \
         names an existing database. A table inside a document or a reply (a comparison, \
         pros and cons) stays there. Use a spreadsheet only when the user says spreadsheet, \
         workbook or Excel, or asks for formulas.";
    const DOCUMENT_RULE: &str = "`CreateDocument` is not for tables, lists or trackers of records: those are \
         databases. A table that is part of a document stays in it.";
    let mut texts: Vec<(String, String)> = assemblies()
        .into_iter()
        .map(|(label, host, code_mode)| {
            (
                label,
                build(AiEditingMode::Full, host, code_mode).prompt.to_string(),
            )
        })
        .collect();
    texts.push((
        "public MCP instructions".to_owned(),
        agent_code_mode::domain::mcp_guides().to_owned(),
    ));
    for (label, text) in &texts {
        let rule = text
            .lines()
            .find(|line| line.starts_with("A request to create a table, list, tracker"))
            .unwrap_or_else(|| panic!("{label}: the table rule"));
        assert_eq!(rule, RULE, "{label}");
        assert!(text.contains(DOCUMENT_RULE), "{label}");
    }
    // Where no spreadsheet can be made, the rule stays and the offer goes.
    for (label, host, code_mode) in assemblies() {
        let off = build(AiEditingMode::Off, host, code_mode).prompt.to_string();
        let rule = off
            .lines()
            .find(|line| line.starts_with("A request to create a table, list, tracker"))
            .unwrap_or_else(|| panic!("{label}: the table rule"));
        assert_eq!(
            rule,
            RULE.strip_suffix(prompt::ai_editing::SPREADSHEET_ALTERNATIVE)
                .expect("the rule ends with the spreadsheet offer"),
            "{label}"
        );
    }
}

/// The two lines only about `EditDocument` that are dropped where it is not
/// offered: one in the SDK's document guidance, one in the mention rules.
#[test]
fn the_prompts_still_carry_the_edit_document_only_lines() {
    let chat = build(AiEditingMode::Full, AiHost::Chat, false)
        .prompt
        .to_string();
    for start in prompt::ai_editing::EDIT_DOCUMENT_ONLY_LINES {
        assert_eq!(
            chat.lines().filter(|line| line.starts_with(start)).count(),
            1,
            "{start}"
        );
    }
}

#[test]
fn a_spreadsheet_anchor_names_its_read_tool_only_where_the_worker_runs() {
    assert!(spreadsheet_anchor_hint(AiEditingMode::Full).contains("ReadSpreadsheet"));
    assert!(spreadsheet_anchor_hint(AiEditingMode::Mechanical).contains("ReadSpreadsheet"));
    let off = spreadsheet_anchor_hint(AiEditingMode::Off);
    for name in withheld(AiEditingMode::Off) {
        assert!(!names_tool(off, &name), "{name}");
    }
    assert!(off.contains("cannot be read here"));
}

/// The upstream description is being reworded on another branch to point
/// table requests at databases. Off must keep that pointer and still drop
/// everything about native kinds, under either wording.
#[test]
fn the_off_create_document_description_keeps_a_database_pointer_under_either_wording() {
    let base = "Create a plaintext document or a native spreadsheet or canvas with link sharing off. A task may still receive its existing creator-team grant; use UpdateSharing for other requested sharing. For a workbook use fileExtension spreadsheet, empty fileContent, and isTask false; then ReadSpreadsheet and EditSpreadsheet to populate cells, formulas and sheets. For a Canvas use fileExtension canvas, empty fileContent, and isTask false; then ReadCanvas and EditCanvas. Native documents are initialized before returning and work without an open editor.";
    let reworded = "Create a plaintext document or a native spreadsheet or canvas with link sharing off. Not for tables, lists or trackers of records: those are databases (QueryDatabase, CREATE DATABASE). A task may still receive its existing creator-team grant; use UpdateSharing for other requested sharing. For a workbook use fileExtension spreadsheet, empty fileContent, and isTask false; then ReadSpreadsheet and EditSpreadsheet to populate cells, formulas and sheets. For a Canvas use fileExtension canvas, empty fileContent, and isTask false; then ReadCanvas and EditCanvas. Native documents work without an open editor. Their content is stored just after this returns: if a read or edit right after creating fails, try it once more.";
    assert_eq!(
        create_document_without_worker(base),
        "Create a plaintext document with link sharing off. A task may still receive its existing creator-team grant; use UpdateSharing for other requested sharing. Spreadsheets and canvases cannot be created here; keep tabular data in a database."
    );
    assert_eq!(
        create_document_without_worker(reworded),
        "Create a plaintext document with link sharing off. Not for tables, lists or trackers of records: those are databases (QueryDatabase, CREATE DATABASE). A task may still receive its existing creator-team grant; use UpdateSharing for other requested sharing. Spreadsheets and canvases cannot be created here; keep tabular data in a database."
    );
    // The live description still has both anchors the rewrite cuts at.
    let live = &build(AiEditingMode::Full, AiHost::AgentSession, false)
        .toolset
        .tools["CreateDocument"]
        .description;
    assert_eq!(
        live.matches(" or a native spreadsheet or canvas").count(),
        1
    );
    assert_eq!(live.matches("For a workbook").count(), 1);
    for text in [base, reworded, live.as_str()] {
        let off = create_document_without_worker(text);
        for word in [
            "native",
            "workbook",
            "Canvas",
            "ReadSpreadsheet",
            "fileExtension",
        ] {
            assert!(!off.contains(word), "{word}: {off}");
        }
    }
}

#[test]
fn upload_file_does_not_send_spreadsheets_to_create_document_where_they_cannot_be_made() {
    let describe = |mode| {
        build(mode, AiHost::Mcp, false).toolset.tools["UploadFile"]
            .description
            .clone()
    };
    assert!(describe(AiEditingMode::Full).contains("native spreadsheets"));
    assert!(describe(AiEditingMode::Mechanical).contains("native spreadsheets"));
    let off = describe(AiEditingMode::Off);
    assert!(!off.contains("spreadsheet"), "{off}");
    assert!(off.contains("use CreateDocument for generated text."));
}

/// A new tool that needs the editing worker, arriving from upstream, would
/// be offered where it can only fail unless it joins the withheld lists. Its
/// description would almost surely name a kind the worker serves, so every
/// offered tool whose own name says spreadsheet, canvas or Word document must
/// be one of the withheld ones, and none of them may be offered in off.
#[test]
fn every_tool_named_for_a_worker_kind_is_withheld_in_off() {
    for (label, host, code_mode) in assemblies() {
        let full = offered_names(&build(AiEditingMode::Full, host, code_mode));
        let off = offered_names(&build(AiEditingMode::Off, host, code_mode));
        for name in &full {
            let worker_kind = ["Spreadsheet", "Canvas", "WordDocument"]
                .iter()
                .any(|kind| name.contains(kind));
            if worker_kind {
                assert!(
                    withheld(AiEditingMode::Off).contains(name),
                    "{label}: {name} is named for a worker kind but is not in the withheld lists"
                );
                assert!(!off.contains(name), "{label}: off offers {name}");
            }
        }
    }
}

/// ReplaceDocumentContent is the markdown edit path wherever EditDocument is
/// not offered. It replaces the whole body, edits by other people since the
/// read included, so it must say so and tell the model to read first.
#[test]
fn replace_document_content_says_it_replaces_edits_made_since_the_read() {
    for mode in AiEditingMode::ALL {
        let tools = build(mode, AiHost::AgentSession, false);
        let description = &tools.toolset.tools[REPLACE_DOCUMENT_CONTENT].description;
        assert!(
            description.contains("including edits other people made after you read it"),
            "{mode:?}: {description}"
        );
        assert!(
            description.contains("call ReadContent immediately before"),
            "{mode:?}"
        );
        assert!(!description.contains("are not overwritten"), "{mode:?}");
    }
    let prompt = build(AiEditingMode::Off, AiHost::Chat, false)
        .prompt
        .to_string();
    assert!(prompt.contains("read it with `ReadContent` immediately before"));
    assert!(prompt.contains("so is anything someone else wrote after your read"));
}

/// Prints what every request carries, per host and editing state. A
/// measurement, never a gate: run it by name with `--ignored --nocapture`.
#[test]
#[ignore = "prints the sent schema sizes; asserts nothing"]
fn print_the_schemas_sent_on_every_request() {
    let sizes = |tools: &ToolSetWithPrompt| -> Vec<(String, usize)> {
        let mut sizes: Vec<(String, usize)> =
            DeferredToolSet::new(tools.toolset.clone(), tools.deferred.clone())
                .request_schemas()
                .unwrap_or_default()
                .into_iter()
                .map(|schema| {
                    let chars = schema.schema.as_value().to_string().len();
                    (schema.name, chars)
                })
                .collect();
        sizes.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        sizes
    };
    let mut hosts: Vec<(String, AiHost, bool)> = TOOL_SEARCH_HOSTS
        .iter()
        .map(|host| (format!("{host:?}"), *host, false))
        .collect();
    hosts.push(("AgentSession code mode".to_owned(), AiHost::AgentSession, true));
    println!("SENT-TOTALS host | state | schemas | characters");
    for (label, host, code_mode) in &hosts {
        for mode in AiEditingMode::ALL {
            let sent = sizes(&build(mode, *host, *code_mode));
            let total: usize = sent.iter().map(|(_, chars)| chars).sum();
            println!("SENT-TOTALS {label} | {mode:?} | {} | {total}", sent.len());
        }
    }
    for mode in AiEditingMode::ALL {
        let sent = sizes(&build(mode, AiHost::Mcp, false));
        let total: usize = sent.iter().map(|(_, chars)| chars).sum();
        println!(
            "SENT-TOTALS Mcp (no deferral) | {mode:?} | {} | {total}",
            sent.len()
        );
    }
    for (label, host, code_mode) in &hosts {
        for mode in AiEditingMode::ALL {
            let sent = sizes(&build(mode, *host, *code_mode));
            println!("SENT-LIST {label} | {mode:?}");
            for (name, chars) in &sent {
                println!("SENT-LIST   {chars:>7} {name}");
            }
            let eager = eager_tools(mode);
            let unlisted: Vec<&str> = sent
                .iter()
                .map(|(name, _)| name.as_str())
                .filter(|name| !crate::EAGER_TOOLS.contains(name))
                .collect();
            let unlisted_in_state: Vec<&str> = sent
                .iter()
                .map(|(name, _)| name.as_str())
                .filter(|name| !eager.contains(name))
                .collect();
            println!("SENT-LIST   not in EAGER_TOOLS: {unlisted:?}");
            println!("SENT-LIST   not in this state's eager list: {unlisted_in_state:?}");
        }
    }
}
