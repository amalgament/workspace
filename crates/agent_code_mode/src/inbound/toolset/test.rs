use super::*;
use documents::domain::editing_mode::{AiEditingMode, with_ai_editing_mode};

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|fixture@example.com").unwrap()
}

async fn describe(
    tool: DescribeCodeTools,
    host: CodeHost,
) -> Result<CodeToolsDescription, CodeModeError> {
    tool.describe(host, &user(), None, &CancellationToken::new())
        .await
}

#[tokio::test]
async fn entity_catalog_is_compact_and_named_entities_list_their_symbols() {
    let catalog = describe(
        DescribeCodeTools {
            task: None,
            names: vec![],
            topics: vec![],
        },
        CodeHost::Session,
    )
    .await
    .unwrap();
    assert!(catalog.tools.len() > 15);
    assert!(catalog.tools.iter().all(|doc| doc.index.is_none()));
    let docs = describe(
        DescribeCodeTools {
            task: None,
            names: vec!["documents".into(), "email".into()],
            topics: vec![],
        },
        CodeHost::Session,
    )
    .await
    .unwrap();
    let documents = docs.tools[0].index.as_deref().unwrap();
    assert!(
        documents
            .contains("`DocumentNamespace.search`: search(query, opts?): AsyncGenerator<Document>")
    );
    assert!(
        docs.tools[1]
            .index
            .as_deref()
            .unwrap()
            .contains("(`macro.email`)")
    );
    assert!(
        docs.tools
            .iter()
            .all(|doc| doc.index.as_ref().unwrap().len() < 16 * 1024)
    );
    assert!(
        describe(
            DescribeCodeTools {
                task: None,
                names: vec!["NameSearch".into()],
                topics: vec![]
            },
            CodeHost::Session
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn guide_only_discovery_omits_catalog_and_limits_are_enforced() {
    let response = describe(
        DescribeCodeTools {
            task: None,
            names: vec![],
            topics: vec![CodeGuideTopic::Examples],
        },
        CodeHost::Session,
    )
    .await
    .unwrap();
    assert!(response.tools.is_empty());
    assert_eq!(
        response.guides[0].markdown,
        include_str!("../../../SKILL.md")
    );
    assert!(
        describe(
            DescribeCodeTools {
                task: None,
                names: vec!["documents".into(); 6],
                topics: vec![]
            },
            CodeHost::Session
        )
        .await
        .is_err()
    );
    assert!(
        describe(
            DescribeCodeTools {
                task: None,
                names: vec![],
                topics: vec![CodeGuideTopic::Search; 5]
            },
            CodeHost::Session
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn task_without_jev_reports_status_and_loads_the_named_areas() {
    let response = describe(
        DescribeCodeTools {
            task: Some("summarize my recent documents".into()),
            names: vec![],
            topics: vec![],
        },
        CodeHost::User,
    )
    .await
    .unwrap();
    let task = response.task_documentation.unwrap();
    assert_eq!(task.status, crate::domain::SelectionStatus::Unconfigured);
    // Without Jev, the areas the task names load by keyword.
    let names: Vec<&str> = task.entities.iter().map(|doc| doc.name.as_str()).collect();
    assert_eq!(names, ["documents"]);
    assert!(response.sdk_guide.unwrap().contains("main({macro})"));
}

#[tokio::test]
async fn user_host_rejects_session_only_guides() {
    for topic in [CodeGuideTopic::Templates, CodeGuideTopic::Examples] {
        assert!(
            describe(
                DescribeCodeTools {
                    task: None,
                    names: vec![],
                    topics: vec![topic],
                },
                CodeHost::User,
            )
            .await
            .is_err()
        );
    }
    assert!(
        describe(
            DescribeCodeTools {
                task: None,
                names: vec![],
                topics: vec![CodeGuideTopic::Search, CodeGuideTopic::Ai],
            },
            CodeHost::User,
        )
        .await
        .is_ok()
    );
}

#[test]
fn user_toolset_exposes_execute_and_discovery_without_session_fields() {
    let tools = user_toolset();
    let mut names: Vec<_> = tools.tools.keys().map(String::as_str).collect();
    names.sort();
    assert_eq!(names, ["DescribeCodeTools", "ExecuteCode", "ReadCodeDocs"]);
    let schema = serde_json::to_value(&tools.tools["ExecuteCode"].input_schema).unwrap();
    assert!(schema["properties"].get("execution_id").is_none());
    assert!(schema["properties"].get("source").is_some());
}

#[test]
fn session_execute_code_assigns_an_id_when_the_agent_omits_one() {
    let schema = serde_json::to_value(&toolset().tools["ExecuteCode"].input_schema).unwrap();
    assert!(schema["properties"].get("execution_id").is_some());
    let required = schema["required"].as_array().unwrap();
    assert!(!required.iter().any(|name| name == "execution_id"));
    let call: ExecuteCode = serde_json::from_value(serde_json::json!({
        "acting_as": "requester",
        "turn_id": "00000000-0000-0000-0000-000000000001",
        "source": "export async function main() { return {data: 1}; }",
    }))
    .unwrap();
    assert!(call.execution_id.is_none());
}

#[test]
fn both_execute_code_descriptions_share_one_runtime_contract() {
    let session = toolset().tools["ExecuteCode"].description.clone();
    let user = user_toolset().tools["ExecuteCode"].description.clone();
    for shared in [
        include_str!("shared/program.md"),
        include_str!("shared/runtime.md"),
    ] {
        assert!(session.contains(shared.trim()));
        assert!(user.contains(shared.trim()));
    }
    assert!(session.contains("execution.reviews.create"));
    assert!(!user.contains("execution.reviews.create"));
    assert!(user.contains("DescribeCodeTools with task"));
}

/// The PresentView schema is read on demand, never sent with every request:
/// `ExecuteCode` names where to read it, and `ReadCodeDocs` returns it whole.
#[test]
fn the_present_view_schema_is_read_on_demand() {
    let schema = dynamic_ui::present_view_schema();
    let session = toolset().tools["ExecuteCode"].description.clone();
    assert!(!session.contains(&schema));
    assert!(session.contains("ReadCodeDocs([\"PresentView\"])"));
    // Without the schema, the description is a few KB, not over 20.
    assert!(
        session.len() < 12 * 1024,
        "ExecuteCode is {} bytes",
        session.len()
    );
    let read = ReadCodeDocs {
        symbols: vec!["PresentView".into()],
    }
    .read()
    .unwrap();
    assert_eq!(read.references.len(), 1);
    assert!(read.references[0].reference.contains(&schema));
}

#[test]
fn symbols_from_an_index_read_as_their_own_references() {
    let read = ReadCodeDocs {
        symbols: vec![
            "TaskNamespace.create".into(),
            "Task".into(),
            "TaskNamespace.missing".into(),
        ],
    }
    .read()
    .unwrap();
    let references: Vec<_> = read
        .references
        .iter()
        .map(|reference| reference.symbol.as_str())
        .collect();
    assert_eq!(references, ["TaskNamespace.create", "Task"]);
    // A method's reference carries its option fields, linked by symbol.
    assert!(read.references[0].reference.contains("`opts.name`"));
    assert!(read.references[0].reference.contains("`Task`"));
    assert!(!read.references[0].reference.contains(".md"));
    assert_eq!(read.unknown, ["TaskNamespace.missing"]);
    assert!(
        ReadCodeDocs { symbols: vec![] }.read().is_err()
            && ReadCodeDocs {
                symbols: vec!["Task".into(); 11]
            }
            .read()
            .is_err()
    );
}

/// The tools a deployment in `mode` withholds; nothing a documentation tool
/// returns there may name one.
fn withheld(mode: AiEditingMode) -> Vec<&'static str> {
    let model = (!mode.runs_model_edits()).then_some(prompt::ai_editing::MODEL_EDIT_TOOLS);
    let worker = (!mode.runs_worker()).then_some(prompt::ai_editing::MECHANICAL_WORKER_TOOLS);
    model.into_iter().chain(worker).flatten().copied().collect()
}

/// Whether `text` names `tool` as a word, not as part of a longer name such
/// as a type (`CommentOnTextRefused`).
fn names_tool(text: &str, tool: &str) -> bool {
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices(tool).any(|(start, _)| {
        !text[..start].chars().next_back().is_some_and(is_name)
            && !text[start + tool.len()..].chars().next().is_some_and(is_name)
    })
}

/// Every `DescribeCodeTools` and `ReadCodeDocs` result a session can get:
/// each entity by name, each guide topic, and each symbol's reference, with
/// what was asked for.
fn documentation_results() -> Vec<(String, String)> {
    let mut results = Vec::new();
    let names: Vec<String> = sdk_documentation()
        .iter()
        .map(|doc| doc.name.clone())
        .collect();
    for names in names.chunks(5) {
        let tool = DescribeCodeTools {
            task: None,
            names: names.to_vec(),
            topics: vec![
                CodeGuideTopic::Search,
                CodeGuideTopic::Ai,
                CodeGuideTopic::Templates,
                CodeGuideTopic::Examples,
            ],
        };
        let described = futures::executor::block_on(describe(tool, CodeHost::Session)).unwrap();
        results.push((
            format!("DescribeCodeTools {names:?}"),
            serde_json::to_string(&described).unwrap(),
        ));
    }
    let catalog = futures::executor::block_on(describe(
        DescribeCodeTools {
            task: None,
            names: vec![],
            topics: vec![],
        },
        CodeHost::Session,
    ))
    .unwrap();
    results.push((
        "DescribeCodeTools catalog".into(),
        serde_json::to_string(&catalog).unwrap(),
    ));
    for symbol in crate::domain::symbol_names() {
        let read = ReadCodeDocs {
            symbols: vec![symbol.to_owned()],
        }
        .read()
        .unwrap();
        results.push((
            format!("ReadCodeDocs {symbol}"),
            serde_json::to_string(&read).unwrap(),
        ));
    }
    results
}

#[test]
fn documentation_tools_name_no_tool_the_editing_state_withholds() {
    // In full, the documents guide names EditDocument in both tools' results,
    // so the check below reaches the text it is about.
    let full = with_ai_editing_mode(AiEditingMode::Full, documentation_results);
    for tool in ["DescribeCodeTools", "ReadCodeDocs"] {
        assert!(
            full.iter()
                .any(|(asked, text)| asked.starts_with(tool) && names_tool(text, "EditDocument")),
            "no {tool} result names EditDocument in full"
        );
    }
    let mut offenders = Vec::new();
    for mode in [AiEditingMode::Off, AiEditingMode::Mechanical] {
        let results = with_ai_editing_mode(mode, documentation_results);
        for (asked, text) in &results {
            for tool in withheld(mode) {
                if names_tool(text, tool) {
                    offenders.push(format!("{}: {asked} names {tool}", mode.as_str()));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "documentation names withheld tools:\n{}",
        offenders.join("\n")
    );
}
