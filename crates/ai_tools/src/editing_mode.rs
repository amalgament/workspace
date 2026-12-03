//! Offering only the editing-worker tools this deployment runs.
//!
//! The state comes from `documents::domain::editing_mode` (the host sets it
//! from `AI_EDITING_MODE`). This module makes the tool list, the eager set,
//! the tool descriptions and the tool-use prompt agree with it:
//!
//! - off: none of the twelve tools that need the editing worker is offered,
//!   no description or prompt line names one, and `CreateDocument` no longer
//!   advertises spreadsheets or canvases.
//! - mechanical: only `EditDocument` and `EditCanvas`, the two that run a
//!   model in the worker, are left out.
//! - full: nothing changes.
//!
//! Where `EditDocument` is not offered, `ReplaceDocumentContent` is sent
//! eagerly in its place, so a markdown edit is one call away as before.
//!
//! No charge moves. The mechanical tools run no model, so they hold no credit
//! and record no usage; `EditDocument` and `EditCanvas`, where offered, keep
//! the admission and metering they already had.

pub use documents::domain::editing_mode::{
    AI_EDITING_MODE_ENV, AiEditingMode, InvalidAiEditingMode, ai_editing_mode,
    init_ai_editing_mode_from_env, with_ai_editing_mode,
};
pub use prompt::ai_editing::{MECHANICAL_WORKER_TOOLS, MODEL_EDIT_TOOLS};

use crate::{AiToolSet, EAGER_TOOLS};

/// The eager markdown edit tool, and the one that stands in for it.
const EDIT_DOCUMENT: &str = "EditDocument";
const REPLACE_DOCUMENT_CONTENT: &str = "ReplaceDocumentContent";

/// Whether a host in `mode` offers the tool `name`.
#[must_use]
pub fn offered(mode: AiEditingMode, name: &str) -> bool {
    (mode.runs_model_edits() || !MODEL_EDIT_TOOLS.contains(&name))
        && (mode.runs_worker() || !MECHANICAL_WORKER_TOOLS.contains(&name))
}

/// One phrase in one tool's description that names a tool a host may not
/// offer, and what that description says instead.
struct Rewording {
    tool: &'static str,
    from: &'static str,
    to: &'static str,
}

/// Descriptions that point at `EditDocument` or `EditCanvas`.
const WITHOUT_MODEL_EDITS: &[Rewording] = &[
    Rewording {
        tool: "CreateSkill",
        from: "Edit an existing skill with EditDocument;",
        to: "Edit an existing skill with ReplaceDocumentContent;",
    },
    Rewording {
        tool: "SaveDatabaseQuery",
        from: ", or quote it verbatim in EditDocument's `instructions`,",
        to: ", or put it verbatim in the body you send to ReplaceDocumentContent,",
    },
    // The restyle it describes is the editing model's; nothing replaces it.
    Rewording {
        tool: "SaveDatabaseQuery",
        from: " EditDocument can restyle a block already in a document (chart type, title, height) and switch an embedded database to another table or view by its `tableId`/`viewId`.",
        to: "",
    },
    Rewording {
        tool: "EditSpreadsheet",
        from: "This is the only way to edit a workbook: EditDocument and CSV or plaintext replacement cannot.",
        to: "This is the only way to edit a workbook: CSV or plaintext replacement cannot.",
    },
    Rewording {
        tool: "EditWordDocument",
        from: "Never build a .docx file in code; EditDocument cannot edit Word documents.",
        to: "Never build a .docx file in code.",
    },
    Rewording {
        tool: "ReadCanvas",
        from: "Edit canvases only with ApplyCanvasEdits or EditCanvas, never EditDocument or Markdown.",
        to: "Edit canvases only with ApplyCanvasEdits, never as Markdown.",
    },
    Rewording {
        tool: "ApplyCanvasEdits",
        from: "; use EditCanvas for design/planning.",
        to: ".",
    },
    Rewording {
        tool: "CreateDocument",
        from: "then ReadCanvas and EditCanvas.",
        to: "then ReadCanvas and ApplyCanvasEdits.",
    },
];

/// Descriptions that point at a tool only the running worker serves.
const WITHOUT_WORKER: &[Rewording] = &[
    Rewording {
        tool: "Comment",
        from: " To comment on a passage of text in a document, use CommentOnText instead; for a message in a channel, use SendChannelMessage.",
        to: " For a message in a channel, use SendChannelMessage.",
    },
    Rewording {
        tool: "ReplaceDocumentContent",
        from: "; use EditSpreadsheet, ApplyCanvasEdits or EditWordDocument for those kinds.",
        to: ".",
    },
    Rewording {
        tool: "UploadFile",
        from: "use CreateDocument for generated text or native spreadsheets.",
        to: "use CreateDocument for generated text.",
    },
];

/// What `CreateDocument` says in place of its native-kind guidance where no
/// spreadsheet or canvas can be read or filled.
const NO_NATIVE_KINDS: &str =
    "Spreadsheets and canvases cannot be created here; keep tabular data in a database.";

/// `CreateDocument`'s description where the editing worker does not run:
/// the upstream text without the offer of a native spreadsheet or canvas and
/// without the guidance for them, which runs from "For a workbook" to the
/// end. What comes before stays, so a pointer to databases added upstream is
/// kept.
fn create_document_without_worker(upstream: &str) -> String {
    let plain = upstream.replace(" or a native spreadsheet or canvas", "");
    let kept = match plain.find("For a workbook") {
        Some(start) => plain[..start].trim_end(),
        None => plain.trim_end(),
    };
    format!("{kept} {NO_NATIVE_KINDS}")
}
const CREATE_DOCUMENT_PROPERTIES_WITHOUT_WORKER: &[(&str, &str)] = &[
    ("fileContent", "The string content of the text document."),
    ("fileExtension", "The extension of a plaintext file."),
];

fn rewordings(mode: AiEditingMode) -> impl Iterator<Item = &'static Rewording> {
    let model = (!mode.runs_model_edits()).then_some(WITHOUT_MODEL_EDITS);
    let worker = (!mode.runs_worker()).then_some(WITHOUT_WORKER);
    model.into_iter().chain(worker).flatten()
}

/// Leave in `toolset` only the tools a host in `mode` offers, and make the
/// descriptions of the rest name no tool that was taken out.
pub(crate) fn retain_offered(toolset: &mut AiToolSet, mode: AiEditingMode) {
    if mode == AiEditingMode::Full {
        return;
    }
    toolset.tools.retain(|name, _| offered(mode, name));
    toolset.user_tools.retain(|name, _| offered(mode, name));
    for rewording in rewordings(mode) {
        if let Some(tool) = toolset.tools.get_mut(rewording.tool) {
            let description = tool.description.replace(rewording.from, rewording.to);
            describe(&mut tool.description, &mut tool.input_schema, description);
        }
    }
    if !mode.runs_worker()
        && let Some(tool) = toolset.tools.get_mut("CreateDocument")
    {
        let description = create_document_without_worker(&tool.description);
        describe(&mut tool.description, &mut tool.input_schema, description);
        for (property, description) in CREATE_DOCUMENT_PROPERTIES_WITHOUT_WORKER {
            if let Some(schema) = tool
                .input_schema
                .get_mut("properties")
                .and_then(|properties| properties.get_mut(*property))
                .and_then(serde_json::Value::as_object_mut)
            {
                schema.insert("description".to_owned(), (*description).into());
            }
        }
    }
}

/// Set a tool's description in both places a model reads it: the tool object
/// (`current`) and the copy schemars writes at the top of its input schema.
fn describe(
    current: &mut String,
    input_schema: &mut serde_json::Map<String, serde_json::Value>,
    description: String,
) {
    if input_schema.contains_key("description") {
        input_schema.insert("description".to_owned(), description.clone().into());
    }
    *current = description;
}

/// [`EAGER_TOOLS`] for a host in `mode`: where `EditDocument` is not offered,
/// `ReplaceDocumentContent` is eager in its place.
#[must_use]
pub fn eager_tools(mode: AiEditingMode) -> Vec<&'static str> {
    eager_tools_from(mode, EAGER_TOOLS)
}

/// `names`, an eager set, for a host in `mode`: `EditDocument` becomes
/// `ReplaceDocumentContent` where model edits do not run.
pub fn eager_tools_from(mode: AiEditingMode, names: &[&'static str]) -> Vec<&'static str> {
    names
        .iter()
        .map(|name| match *name {
            EDIT_DOCUMENT if !mode.runs_model_edits() => REPLACE_DOCUMENT_CONTENT,
            name => name,
        })
        .collect()
}

/// `text` (a tool-use prompt or server instructions) for a host in `mode`:
/// without guidance for tools it does not offer.
#[must_use]
pub fn guidance_for(mode: AiEditingMode, text: &str) -> String {
    match mode {
        AiEditingMode::Off => prompt::ai_editing::without_editing_worker(text),
        AiEditingMode::Mechanical => prompt::ai_editing::without_model_edits(text),
        AiEditingMode::Full => text.to_owned(),
    }
}

/// [`guidance_for`] for the SDK area guidance appended to a prompt: the same
/// lines go or are reworded, and no note is added (the tool rules before it
/// carry the note).
#[must_use]
pub fn guides_for(mode: AiEditingMode, text: &str) -> String {
    match mode {
        AiEditingMode::Off => prompt::ai_editing::guides_without_editing_worker(text),
        AiEditingMode::Mechanical => prompt::ai_editing::guides_without_model_edits(text),
        AiEditingMode::Full => text.to_owned(),
    }
}

/// What `ExecuteCode` says about markdown edits (the SDK's
/// `edit(instructions)` runs a model in the editing worker), and what it
/// says where that is not offered: the SDK's own read and whole-body write.
const CODE_TOOL_MODEL_EDIT: (&str, &str) = (
    "Change the text of existing markdown documents and task bodies in place with the SDK document edit(instructions) method; pass {fast: true} for small edits, because a full edit can take tens of seconds of the execution deadline.",
    "Change the text of an existing markdown document or task body by reading it with document.contentWithRevision() and writing its complete new body with document.setContent(markdown, {expectedRevision}); document.edit(instructions) is turned off here.",
);

/// What `ExecuteCode` says about canvases and spreadsheets, which only the
/// running worker reads or edits.
const CODE_TOOL_WORKER_KINDS: &str = " Read and edit canvases with document.canvas(). Read, calculate and edit native spreadsheets with macro.documents.spreadsheet(document).";

/// The description of a code-mode tool (`ExecuteCode`) for a host in `mode`.
/// Those tools are served outside [`crate::tools_for`], so their host calls
/// this where it lists them.
#[must_use]
pub fn code_tool_description(mode: AiEditingMode, description: &str) -> String {
    if mode.runs_model_edits() {
        return description.to_owned();
    }
    let description = description.replace(CODE_TOOL_MODEL_EDIT.0, CODE_TOOL_MODEL_EDIT.1);
    if mode.runs_worker() {
        description
    } else {
        description.replace(CODE_TOOL_WORKER_KINDS, "")
    }
}

/// What a discussion anchored to a spreadsheet range tells the agent to do
/// with it in `mode`.
#[must_use]
pub fn spreadsheet_anchor_hint(mode: AiEditingMode) -> &'static str {
    if mode.runs_worker() {
        "Use ReadSpreadsheet to read the live cells in this range."
    } else {
        "The cells in this range cannot be read here; say so if the answer needs them."
    }
}

#[cfg(test)]
mod test;
