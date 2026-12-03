//! OpenCode, whose ACP server is built in (`agentInfo.name = "OpenCode"`).
//!
//! Writes no `_meta` on tool frames. Its subagent tool is `task`, kind
//! `think`, with the Task-tool arguments; the child runs as a separate
//! OpenCode session whose activity is never streamed into the parent. What
//! the parent sees is the completion, read as [`TaskOutput`]:
//!
//! ```json
//! { "output": "<task id=\"ses_…\" state=\"completed\">\n<task_result>\n…\n</task_result>\n</task>",
//!   "metadata": { "parentSessionId": "ses_…", "sessionId": "ses_…",
//!                 "model": { "modelID": "…", "providerID": "…" }, "truncated": false } }
//! ```
//!
//! or, on failure, `{ "error": "…", "metadata": { … } }`.

use lazy_regex::{regex_captures, regex_is_match};
use serde::Deserialize;
use serde_json::Value;

use super::{HarnessReader, ToolFrame, generic, raw};
use crate::domain::model::SubagentResult;

/// Reader for OpenCode's conventions.
pub struct OpenCode;

/// The `task` tool's `rawOutput`.
#[derive(Debug, Deserialize)]
struct TaskOutput {
    output: Option<String>,
    error: Option<String>,
    metadata: Option<TaskMetadata>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaskMetadata {
    session_id: Option<String>,
    model: Option<TaskModel>,
}

#[derive(Debug, Deserialize)]
struct TaskModel {
    #[serde(rename = "providerID")]
    provider_id: String,
    #[serde(rename = "modelID")]
    model_id: String,
}

/// The name suffix of the free-text box OpenCode's `question` tool sends
/// beside each choice (`q0` and `q0_custom`).
const CUSTOM_ANSWER_SUFFIX: &str = "_custom";

impl HarnessReader for OpenCode {
    fn announces(&self, name: &str) -> bool {
        regex_is_match!(r"(?i)^opencode", name)
    }

    /// OpenCode's `question` tool asks through `elicitation/create` with a
    /// choice `q<N>` and a free-text `q<N>_custom` titled `<header> (other)`
    /// and described "Type your own answer". It writes no `_meta`, so the
    /// shared marker is read first and then the name and title.
    fn custom_answer_for(&self, name: &str, property: &Value) -> Option<String> {
        generic::custom_answer_for(name, property).or_else(|| custom_answer(name, property))
    }

    fn subagent_result(&self, frame: &ToolFrame<'_>) -> Option<SubagentResult> {
        let raw_output = frame.raw_output;
        let Some(output) =
            raw::<TaskOutput>(raw_output).filter(|_| raw_output.is_some_and(Value::is_object))
        else {
            return generic::subagent_result(frame);
        };
        let metadata = output.metadata;
        let result = SubagentResult {
            text: output.output.as_deref().map(task_result_text),
            error: output.error,
            agent_id: metadata.as_ref().and_then(|meta| meta.session_id.clone()),
            model: metadata
                .and_then(|meta| meta.model)
                .map(|model| format!("{}/{}", model.provider_id, model.model_id)),
            ..SubagentResult::default()
        };
        (!result.is_empty()).then_some(result)
    }
}

/// The choice `name` is the free-text companion of, by OpenCode's naming:
/// a plain string (no choices) named `<choice>_custom` and titled
/// `… (other)`. A property with any `_meta` is never read by name.
fn custom_answer(name: &str, property: &Value) -> Option<String> {
    if property.get("_meta").is_some() {
        return None;
    }
    let free_text = property.get("type").and_then(Value::as_str) == Some("string")
        && property.get("oneOf").is_none()
        && property.get("enum").is_none();
    let titled_other = property
        .get("title")
        .and_then(Value::as_str)
        .is_some_and(|title| regex_is_match!(r"(?i)\(other\)\s*$", title));
    (free_text && titled_other)
        .then(|| name.strip_suffix(CUSTOM_ANSWER_SUFFIX))
        .flatten()
        .filter(|choice| !choice.is_empty())
        .map(str::to_owned)
}

/// The answer inside OpenCode's `<task …><task_result>…</task_result></task>`
/// wrapper, or the text untouched when it is not wrapped.
#[must_use]
pub fn task_result_text(output: &str) -> String {
    match regex_captures!(
        r"(?s)<task_(?:result|error)>\s*(.*?)\s*</task_(?:result|error)>",
        output
    ) {
        Some((_, inner)) => inner.to_owned(),
        None => output.to_owned(),
    }
}
