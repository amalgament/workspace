//! Document tools where the AI editing worker does not run
//! (`domain::editing_mode`): they refuse plainly instead of calling it.

use super::*;
use crate::domain::editing_mode::{
    AiEditingMode, NO_CANVASES, NO_SPREADSHEETS, SPREADSHEET_NOT_READABLE, with_ai_editing_mode,
};
use crate::inbound::toolset::edit_document::test::{
    FakeDocumentService, FakeEditingWorker, request_context, tool_context,
};
use ai_toolset::AsyncTool;

/// Run `future` to its end with `mode` in force. A current-thread runtime
/// polls it on this thread, so the scoped state covers the whole call.
fn in_mode<T>(mode: AiEditingMode, future: impl Future<Output = T>) -> T {
    with_ai_editing_mode(mode, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a test runtime")
            .block_on(future)
    })
}

fn create(extension: &str, content: &str) -> CreateDocument {
    CreateDocument {
        document_name: "Budget".into(),
        file_extension: extension.into(),
        file_content: content.into(),
        is_task: false,
        project_id: None,
    }
}

#[test]
fn off_refuses_a_native_spreadsheet_or_canvas_before_creating_anything() {
    for (extension, expected) in [("spreadsheet", NO_SPREADSHEETS), ("canvas", NO_CANVASES)] {
        // The fakes panic if creation, a team lookup or the worker is reached.
        let context = tool_context(
            FakeDocumentService::new(extension),
            FakeEditingWorker::default(),
        );
        let tool = create(extension, "");
        let error = in_mode(AiEditingMode::Off, tool.call(context, request_context()))
            .err()
            .expect("a native document is refused where the worker is off");
        assert_eq!(error.description, expected, "{extension}");
    }
}

#[test]
fn off_still_creates_plain_text_documents() {
    let created = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let context = tool_context(
        FakeDocumentService::new("md").with_created_link_share(created.clone()),
        FakeEditingWorker::default(),
    );
    let tool = create("md", "# Notes");
    let error = in_mode(AiEditingMode::Off, tool.call(context, request_context()))
        .err()
        .expect("the fake stops creation once it is reached");
    assert_eq!(error.description, "creation stopped by test");
    assert_eq!(created.lock().unwrap().len(), 1);
}

#[test]
fn mechanical_names_the_direct_canvas_edit_when_a_canvas_comes_with_content() {
    let context = tool_context(
        FakeDocumentService::new("canvas"),
        FakeEditingWorker::default(),
    );
    let tool = create("canvas", r#"{"version":2,"document":{}}"#);
    let error = in_mode(
        AiEditingMode::Mechanical,
        tool.call(context, request_context()),
    )
    .err()
    .expect("a canvas with content is refused");
    assert!(error.description.contains("ApplyCanvasEdits"));
    assert!(!error.description.contains("EditCanvas"));
}

#[test]
fn off_says_plainly_that_a_spreadsheet_cannot_be_read() {
    // The fake worker panics on a spreadsheet call: the refusal comes first.
    let context = tool_context(
        FakeDocumentService::new("spreadsheet"),
        FakeEditingWorker::default(),
    );
    let tool = ReadContent {
        document_id: uuid::Uuid::nil(),
    };
    let error = in_mode(AiEditingMode::Off, tool.call(context, request_context()))
        .err()
        .expect("a spreadsheet cannot be read where the worker is off");
    assert_eq!(error.description, SPREADSHEET_NOT_READABLE);
}

fn replace_error(mode: AiEditingMode, file_type: &str) -> String {
    let context = tool_context(
        FakeDocumentService::new(file_type),
        FakeEditingWorker::default(),
    );
    let tool = ReplaceDocumentContent {
        document_id: uuid::Uuid::nil().to_string(),
        markdown: "# New body".into(),
    };
    in_mode(mode, tool.call(context, request_context()))
        .err()
        .expect("only markdown can be replaced")
        .description
}

#[test]
fn off_answers_a_word_document_without_naming_the_word_tools() {
    let error = replace_error(AiEditingMode::Off, "docx");
    for tool in ["ReadWordDocument", "EditWordDocument", "EditDocument"] {
        assert!(!error.contains(tool), "{error}");
    }
    assert!(error.contains("readable but not editable"));
    assert!(error.contains("`docx` file"));
}

#[test]
fn where_the_worker_runs_a_word_document_is_pointed_at_the_word_tools() {
    for mode in [AiEditingMode::Mechanical, AiEditingMode::Full] {
        let error = replace_error(mode, "docx");
        assert!(error.contains("ReadWordDocument"), "{mode:?}");
        assert!(error.contains("EditWordDocument"), "{mode:?}");
        // The message is shared by both markdown edit tools, so it names
        // neither; EditDocument is not offered in the mechanical state.
        assert!(!error.contains("EditDocument"), "{mode:?}: {error}");
    }
}

/// Text a tool hands back to the model is not covered by the tool-list pins.
/// This reads the source of the crates that own the worker-backed tools and
/// lists every file whose string literals name one, so a new one (or a new
/// worker tool from upstream) has to be looked at and made state-aware.
#[test]
fn only_known_files_name_an_editing_worker_tool_in_their_text() {
    const TOOLS: [&str; 12] = [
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
    ];
    /// Files whose text names one of the tools, and why that is honest in
    /// every state. Paths are relative to `crates/`.
    const KNOWN: [&str; 12] = [
        // Follows the state: `for_mode` and the off branches.
        "documents/src/domain/content.rs",
        // Follows the state: the refusal texts.
        "documents/src/domain/editing_mode.rs",
        // Results of the canvas tools, which name their own read tool; reached only through tools offered with it.
        "documents/src/domain/canvas.rs",
        // The tools themselves; not offered where they cannot work.
        "documents/src/inbound/toolset/canvas.rs",
        "documents/src/inbound/toolset/comment_on_text.rs",
        "documents/src/inbound/toolset/edit_document.rs",
        "documents/src/inbound/toolset/spreadsheet.rs",
        "documents/src/inbound/toolset/word_document.rs",
        "forms/src/inbound/toolset/edit_form.rs",
        // Descriptions reworded per state by `ai_tools::editing_mode`.
        "documents/src/inbound/toolset/create_document.rs",
        "documents/src/inbound/toolset/create_skill.rs",
        "documents/src/inbound/toolset/replace_document_content.rs",
    ];

    fn sources(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("a source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                found.push(path);
            }
        }
    }
    /// The string literals of `source`, roughly: what sits between quotes on
    /// lines that are not comments.
    fn literals(source: &str) -> String {
        source
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .flat_map(|line| line.split('"').skip(1).step_by(2))
            .collect::<Vec<_>>()
            .join("\n")
    }

    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crates directory");
    let mut files = Vec::new();
    sources(&crates.join("documents/src"), &mut files);
    sources(&crates.join("forms/src"), &mut files);
    let mut naming: Vec<String> = files
        .iter()
        .filter(|path| {
            let name = path.to_string_lossy();
            // Tests quote tool names to check them.
            !name.contains("test") && !name.ends_with("toolset.rs")
        })
        .filter(|path| {
            let text = literals(&std::fs::read_to_string(path).expect("a source file"));
            TOOLS.iter().any(|tool| text.contains(tool))
        })
        .map(|path| {
            path.strip_prefix(crates)
                .expect("under crates")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    naming.sort();
    let mut known: Vec<String> = KNOWN.iter().map(|path| (*path).to_owned()).collect();
    known.sort();
    assert_eq!(naming, known);
}
