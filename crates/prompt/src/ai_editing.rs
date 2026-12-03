//! Tool-use guidance for a deployment that does not run all of the AI editing
//! worker.
//!
//! Two tools run a model in the editing worker (`EditDocument`,
//! `EditCanvas`); ten more need the worker for a mechanical route (the other
//! canvas tools, spreadsheets, Word documents, `CommentOnText`, `EditForm`).
//! A host that does not offer a tool must not be told to use it, so these
//! functions take rendered guidance and return it without that tool.
//!
//! How to use one tool lives in that tool's description, which goes when the
//! tool goes (`ai_tools::editing_mode` rewords the descriptions that point at
//! a withheld tool). What is left to handle here is the text that names
//! `EditDocument` outside its own description: the mention rules in this
//! crate, the server instructions, and the SDK's document and database
//! guidance (`@agent` blocks), which `ai_tools` appends to the prompt.
//!
//! They work on the rendered text, by line and by exact phrase, so every
//! composed prompt and every host is covered in one place. `ai_tools` tests
//! the result on the assembled prompt of every host: nothing a model reads
//! names a withheld tool.

/// The tool that edits a markdown document with a model.
const EDIT_DOCUMENT: &str = "EditDocument";
/// The tool that takes its place: the same change, written out by the model
/// itself, with no editing worker.
const REPLACE_DOCUMENT_CONTENT: &str = "ReplaceDocumentContent";

/// The tools that run a model in the editing worker.
pub const MODEL_EDIT_TOOLS: &[&str] = &[EDIT_DOCUMENT, "EditCanvas"];

/// The tools that need the editing worker but run no model.
pub const MECHANICAL_WORKER_TOOLS: &[&str] = &[
    "ApplyCanvasEdits",
    "CalculateSpreadsheet",
    "CommentOnText",
    "EditForm",
    "EditSpreadsheet",
    "EditWordDocument",
    "ReadCanvas",
    "ReadSpreadsheet",
    "ReadWordDocument",
    "RenderCanvas",
];

/// Guidance that is only about how `EditDocument` takes its instructions.
/// A line starting with one of these is dropped where the tool is not offered.
/// The first is in the SDK's document guidance, the second in `mentions`.
pub const EDIT_DOCUMENT_ONLY_LINES: &[&str] = &[
    "The same applies to `EditDocument`:",
    "`EditDocument` takes no mention tags in `instructions`;",
];

/// What the model reads in place of the `EditDocument` guidance.
const REPLACE_NOTE: &str = "\n\nTo change an existing Markdown document, read it with `ReadContent` immediately before, then send its complete new body to `ReplaceDocumentContent`, unchanged parts included: anything left out is removed, and so is anything someone else wrote after your read. Write that body as you would `CreateDocument` content, mention tags included.\n";

/// What the model reads in place of the worker tools' guidance where the
/// editing worker does not run.
const NO_WORKER_NOTE: &str = "\nSpreadsheets and canvases cannot be created, read or edited with tools here. Word (.docx) documents cannot be edited, an existing form's questions cannot be changed, and a comment cannot be anchored to a passage of text. If a request needs one of these, say so plainly. Keep tabular data in a database instead of a spreadsheet.\n";

/// A sentence, in the databases guidance, that offers a spreadsheet as the
/// alternative to a database. Dropped where no spreadsheet can be made.
pub const SPREADSHEET_ALTERNATIVE: &str = " Use a spreadsheet only when the user says spreadsheet, workbook or Excel, or asks for formulas.";

fn is_edit_document_only_line(line: &str) -> bool {
    EDIT_DOCUMENT_ONLY_LINES
        .iter()
        .any(|start| line.starts_with(start))
}

/// `rendered` with no line that tells the model to use `EditDocument`:
/// the lines only about it are gone and markdown edits go to
/// `ReplaceDocumentContent`. No note is added; see [`without_model_edits`].
#[must_use]
pub fn guides_without_model_edits(rendered: &str) -> String {
    let kept: String = rendered
        .split_inclusive('\n')
        .filter(|line| !is_edit_document_only_line(line))
        .collect();
    kept.replace(EDIT_DOCUMENT, REPLACE_DOCUMENT_CONTENT)
}

/// [`guides_without_model_edits`], also without the offer of a spreadsheet
/// as an alternative to a database. No note is added; see
/// [`without_editing_worker`].
#[must_use]
pub fn guides_without_editing_worker(rendered: &str) -> String {
    guides_without_model_edits(rendered).replace(SPREADSHEET_ALTERNATIVE, "")
}

/// `rendered` for a host that offers every editing-worker tool except the two
/// that run a model: no line tells the model to use `EditDocument`, markdown
/// edits go to `ReplaceDocumentContent`, and a note says how.
#[must_use]
pub fn without_model_edits(rendered: &str) -> String {
    let mut kept = guides_without_model_edits(rendered);
    kept.push_str(REPLACE_NOTE);
    kept
}

/// `rendered` for a host that offers no editing-worker tool: as
/// [`without_model_edits`], without the offer of a spreadsheet as an
/// alternative to a database, and with a note that spreadsheets, canvases
/// and Word documents cannot be worked on here.
#[must_use]
pub fn without_editing_worker(rendered: &str) -> String {
    let mut kept = guides_without_editing_worker(rendered);
    kept.push_str(REPLACE_NOTE);
    kept.push_str(NO_WORKER_NOTE);
    kept
}

#[cfg(test)]
mod test {
    use super::*;

    /// Every composed prompt this crate renders for a host. The SDK guidance
    /// a host appends is checked where it is assembled, in `ai_tools`.
    fn rendered_prompts() -> Vec<(&'static str, String)> {
        vec![
            ("chat", crate::TOOL_USE_PROMPT.to_string()),
            ("session", crate::SESSION_TOOL_USE_PROMPT.to_string()),
            (
                "code mode session",
                crate::CODE_MODE_SESSION_TOOL_USE_PROMPT.to_string(),
            ),
            ("direct", crate::DIRECT_TOOL_USE_PROMPT.to_string()),
            ("mcp", crate::mcp_instructions("https://example.test")),
        ]
    }

    /// The non-blank lines of `text`. Blank lines only separate paragraphs,
    /// and a note appended to a prompt adds some.
    fn lines(text: &str) -> Vec<&str> {
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .collect()
    }

    /// The lines of `before` that are not in `after` verbatim.
    fn changed<'a>(before: &'a str, after: &str) -> Vec<&'a str> {
        let after: std::collections::HashSet<&str> = lines(after).into_iter().collect();
        lines(before)
            .into_iter()
            .filter(|line| !after.contains(line))
            .collect()
    }

    /// The first of `tools` that `text` names.
    fn names_any(text: &str, tools: &[&'static str]) -> Option<&'static str> {
        tools.iter().copied().find(|name| text.contains(name))
    }

    #[test]
    fn the_mention_rules_still_carry_the_line_this_module_drops() {
        // A reworded section would otherwise slip through untouched. The
        // other line is in the SDK's document guidance; `ai_tools` pins it.
        let chat = crate::TOOL_USE_PROMPT.to_string();
        assert_eq!(
            lines(&chat)
                .iter()
                .filter(|line| line.starts_with(EDIT_DOCUMENT_ONLY_LINES[1]))
                .count(),
            1
        );
    }

    #[test]
    fn without_model_edits_names_neither_model_tool_on_any_prompt() {
        for (host, prompt) in rendered_prompts() {
            let kept = without_model_edits(&prompt);
            assert_eq!(names_any(&kept, MODEL_EDIT_TOOLS), None, "{host}");
            assert!(kept.contains("`ReplaceDocumentContent`"), "{host}");
            assert!(kept.ends_with(REPLACE_NOTE), "{host}");
        }
    }

    #[test]
    fn without_model_edits_changes_only_lines_that_name_a_model_tool() {
        for (host, prompt) in rendered_prompts() {
            let kept = without_model_edits(&prompt);
            for line in changed(&prompt, &kept) {
                assert!(
                    names_any(line, MODEL_EDIT_TOOLS).is_some(),
                    "{host}: an unrelated line changed: {line}"
                );
            }
            // Only the EditDocument-only lines are gone; the rest of the
            // changed lines are still there, reworded.
            let dropped = lines(&prompt)
                .iter()
                .filter(|line| is_edit_document_only_line(line))
                .count();
            assert_eq!(
                lines(&kept).len(),
                lines(&prompt).len() - dropped + lines(REPLACE_NOTE).len(),
                "{host}"
            );
        }
    }

    #[test]
    fn without_editing_worker_names_no_worker_tool_on_any_prompt() {
        for (host, prompt) in rendered_prompts() {
            let kept = without_editing_worker(&prompt);
            assert_eq!(names_any(&kept, MODEL_EDIT_TOOLS), None, "{host}");
            assert_eq!(names_any(&kept, MECHANICAL_WORKER_TOOLS), None, "{host}");
            assert!(kept.contains("`ReplaceDocumentContent`"), "{host}");
            assert!(kept.ends_with(NO_WORKER_NOTE), "{host}");
            assert!(kept.contains("Keep tabular data in a database"), "{host}");
        }
    }

    #[test]
    fn without_editing_worker_changes_only_lines_that_name_a_withheld_tool() {
        for (host, prompt) in rendered_prompts() {
            let kept = without_editing_worker(&prompt);
            let dropped = lines(&prompt)
                .iter()
                .filter(|line| is_edit_document_only_line(line))
                .count();
            assert_eq!(
                lines(&kept).len(),
                lines(&prompt).len() - dropped
                    + lines(REPLACE_NOTE).len()
                    + lines(NO_WORKER_NOTE).len(),
                "{host}"
            );
            for line in changed(&prompt, &kept) {
                assert!(
                    line.contains(SPREADSHEET_ALTERNATIVE)
                        || names_any(line, MODEL_EDIT_TOOLS).is_some(),
                    "{host}: an unrelated line changed: {line}"
                );
            }
        }
    }

    /// The databases guidance sends table requests to databases and offers a
    /// spreadsheet as the alternative. Off keeps the rule and drops the
    /// offer; mechanical can still make a workbook, so it keeps all of it.
    #[test]
    fn off_keeps_the_tables_are_databases_rule_and_drops_the_spreadsheet_offer() {
        let rule = "A request to create a table, list, tracker, log or roster of records means a database: `QueryDatabase` with `CREATE DATABASE`, or `CREATE TABLE` when the user names an existing database. A table inside a document or a reply (a comparison, pros and cons) stays there.";
        let guidance = format!("{rule}{SPREADSHEET_ALTERNATIVE}\n\nother line\n");
        let off = guides_without_editing_worker(&guidance);
        assert_eq!(off, format!("{rule}\n\nother line\n"));
        assert_eq!(guides_without_model_edits(&guidance), guidance);
        assert!(without_editing_worker(&guidance).contains("Spreadsheets and canvases cannot be created"));
        assert!(without_model_edits(&guidance).starts_with(&guidance));
    }

    #[test]
    fn the_guide_forms_add_no_note() {
        let guide = "Change it with the `EditDocument` tool.\nThe same applies to `EditDocument`: ids.\nlast\n";
        assert_eq!(
            guides_without_model_edits(guide),
            "Change it with the `ReplaceDocumentContent` tool.\nlast\n"
        );
        assert_eq!(guides_without_editing_worker(guide), guides_without_model_edits(guide));
    }
}
