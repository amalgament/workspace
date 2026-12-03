//! Which parts of the AI editing worker this deployment runs.
//!
//! The worker serves two kinds of routes. Two call a model provider on the
//! platform's keys (`EditDocument`, `EditCanvas`). The rest are mechanical:
//! they read or change a live document with no model (canvas read, render
//! and apply, spreadsheets, Word documents, inline comment marks, form
//! edits). A deployment picks one of three states, and the tools offered to a
//! model follow it, so a model is never offered a tool that can only fail.
//!
//! Mechanical routes run no model, so they need no credit hold and record no
//! usage. Nothing here changes who is charged for a model edit: in the full
//! state `EditDocument` and `EditCanvas` keep their own admission and metering
//! (`domain::ai_editing`, `domain::canvas`).

use std::cell::Cell;
use std::str::FromStr;
use std::sync::OnceLock;

/// The environment variable a host sets to choose the state.
pub const AI_EDITING_MODE_ENV: &str = "AI_EDITING_MODE";

/// How much of the AI editing worker this deployment runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiEditingMode {
    /// The worker does not run. No tool that needs it is offered.
    Off,
    /// The worker runs with its model routes refused. Tools that need a
    /// mechanical route are offered; `EditDocument` and `EditCanvas` are not.
    Mechanical,
    /// The worker runs with every route. Every tool is offered.
    Full,
}

/// A value of [`AI_EDITING_MODE_ENV`] that names no state.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("{AI_EDITING_MODE_ENV} must be off, mechanical or full, not {0:?}")]
pub struct InvalidAiEditingMode(
    /// The value as it was set.
    pub String,
);

impl FromStr for AiEditingMode {
    type Err = InvalidAiEditingMode;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "off" => Ok(Self::Off),
            "mechanical" => Ok(Self::Mechanical),
            "full" => Ok(Self::Full),
            other => Err(InvalidAiEditingMode(other.to_owned())),
        }
    }
}

impl AiEditingMode {
    /// Every state, for tests that pin each one.
    pub const ALL: [Self; 3] = [Self::Off, Self::Mechanical, Self::Full];

    /// The setting's spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Mechanical => "mechanical",
            Self::Full => "full",
        }
    }

    /// Whether the worker runs at all, so its mechanical routes answer.
    #[must_use]
    pub fn runs_worker(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// Whether the worker's model routes answer.
    #[must_use]
    pub fn runs_model_edits(self) -> bool {
        matches!(self, Self::Full)
    }

    /// The state `value` names. Unset or empty is [`Self::Full`], which is
    /// how the tools behaved before this setting existed.
    pub fn parse_setting(value: Option<&str>) -> Result<Self, InvalidAiEditingMode> {
        match value.map(str::trim) {
            None | Some("") => Ok(Self::Full),
            Some(value) => value.parse(),
        }
    }

    fn from_env() -> Result<Self, InvalidAiEditingMode> {
        let setting = env::AiEditingMode::new();
        Self::parse_setting(setting.as_ref().and_then(env::AiEditingMode::value))
    }
}

/// The `AI_EDITING_MODE` variable, read the way every service reads its
/// environment (`APP_SECRETS_JSON` included).
mod env {
    macro_env_var::maybe_env_var! {
        pub(super) struct AiEditingMode;
    }
}

/// The state of this process, read once from [`AI_EDITING_MODE_ENV`].
static PROCESS_MODE: OnceLock<AiEditingMode> = OnceLock::new();

thread_local! {
    /// A state that replaces the process's for one synchronous call on this
    /// thread; see [`with_ai_editing_mode`].
    static SCOPED_MODE: Cell<Option<AiEditingMode>> = const { Cell::new(None) };
}

/// Read [`AI_EDITING_MODE_ENV`] and fix this process's state. A host calls it
/// at startup so a misspelt value stops the process there. Returns the state
/// in force.
pub fn init_ai_editing_mode_from_env() -> Result<AiEditingMode, InvalidAiEditingMode> {
    let mode = AiEditingMode::from_env()?;
    Ok(*PROCESS_MODE.get_or_init(|| mode))
}

/// The state in force: the one [`with_ai_editing_mode`] set for this call,
/// else the process's. A process that never called
/// [`init_ai_editing_mode_from_env`] reads the variable here; a value that
/// names no state is then treated as [`AiEditingMode::Off`], the state that
/// offers the least.
#[must_use]
pub fn ai_editing_mode() -> AiEditingMode {
    SCOPED_MODE.get().unwrap_or_else(|| {
        *PROCESS_MODE.get_or_init(|| {
            AiEditingMode::from_env().unwrap_or_else(|error| {
                tracing::error!(%error, "invalid AI editing mode; offering no editing worker tools");
                AiEditingMode::Off
            })
        })
    })
}

/// Run `f` with `mode` in force on this thread, whatever the process's state.
///
/// For work that must not depend on the environment (schema generation always
/// runs as [`AiEditingMode::Full`]) and for tests that pin one state. `f` is
/// synchronous, so the state cannot leak into another task.
pub fn with_ai_editing_mode<R>(mode: AiEditingMode, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<AiEditingMode>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SCOPED_MODE.set(self.0);
        }
    }
    let _restore = Restore(SCOPED_MODE.replace(Some(mode)));
    f()
}

/// What a model reads when it asks for a native spreadsheet where the worker
/// that reads and fills one does not run.
pub const NO_SPREADSHEETS: &str = "Spreadsheets cannot be created or filled in this workspace. For tabular data, use a database instead: the database tools create tables with typed columns and rows. A Markdown document can hold a small table.";

/// What a model reads when it asks for a native canvas where the worker that
/// reads and edits one does not run.
pub const NO_CANVASES: &str = "Canvases cannot be created or edited by AI in this workspace. Say so plainly; a person can still make one in the app.";

/// What a model reads when it asks for a spreadsheet's content where the
/// worker that reads one does not run.
pub const SPREADSHEET_NOT_READABLE: &str = "This spreadsheet cannot be read here: reading spreadsheets is turned off in this workspace. Say so plainly. Tabular data kept in a database can be read with the database tools.";

/// What a caller reads when it writes a markdown body against a revision
/// where the worker that does so does not run. Reads still work.
pub const REVISION_WRITES_OFF: &str = "Writing a document body against a revision is turned off in this workspace; nothing was written. Do not retry. Replace the whole body with ReplaceDocumentContent instead, right after reading it.";

/// What a caller reads when it calls a route that needs the AI editing
/// worker where it does not run.
pub const WORKER_FEATURE_OFF: &str = "This feature is turned off in this workspace; nothing was changed. Do not retry. For a markdown document use ReadContent and ReplaceDocumentContent; keep tabular data in a database.";

/// A native document kind `CreateDocument` makes that needs the worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeKind {
    /// A native workbook.
    Spreadsheet,
    /// A native canvas.
    Canvas,
}

/// Why `CreateDocument` refuses a native `kind` in `mode`, if it does.
///
/// With the worker off, a new spreadsheet or canvas could not be read or
/// filled afterwards, so creating one is refused. With only the model routes
/// off, a canvas that was asked for with content is still refused, and the
/// message names the direct edit tool instead of `EditCanvas`.
#[must_use]
pub fn create_refusal(
    mode: AiEditingMode,
    kind: NativeKind,
    empty_and_not_a_task: bool,
) -> Option<&'static str> {
    match (mode, kind) {
        (AiEditingMode::Off, NativeKind::Spreadsheet) => Some(NO_SPREADSHEETS),
        (AiEditingMode::Off, NativeKind::Canvas) => Some(NO_CANVASES),
        (AiEditingMode::Mechanical, NativeKind::Canvas) if !empty_and_not_a_task => Some(
            "Create canvases with empty fileContent and isTask false, then use ReadCanvas and ApplyCanvasEdits to populate the scene",
        ),
        (AiEditingMode::Mechanical | AiEditingMode::Full, _) => None,
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn the_setting_names_three_states_and_unset_is_full() {
        assert_eq!(AiEditingMode::parse_setting(None), Ok(AiEditingMode::Full));
        assert_eq!(
            AiEditingMode::parse_setting(Some("")),
            Ok(AiEditingMode::Full)
        );
        for mode in AiEditingMode::ALL {
            assert_eq!(AiEditingMode::parse_setting(Some(mode.as_str())), Ok(mode));
        }
        for value in ["on", "true", "OFF", "Mechanical", "mechanical,full"] {
            assert_eq!(
                AiEditingMode::parse_setting(Some(value)),
                Err(InvalidAiEditingMode(value.to_owned())),
                "{value}"
            );
        }
    }

    #[test]
    fn each_state_says_what_the_worker_runs() {
        let runs = |mode: AiEditingMode| (mode.runs_worker(), mode.runs_model_edits());
        assert_eq!(runs(AiEditingMode::Off), (false, false));
        assert_eq!(runs(AiEditingMode::Mechanical), (true, false));
        assert_eq!(runs(AiEditingMode::Full), (true, true));
    }

    #[test]
    fn a_scoped_state_replaces_the_process_state_and_is_restored() {
        let outer = with_ai_editing_mode(AiEditingMode::Mechanical, || {
            let inner = with_ai_editing_mode(AiEditingMode::Off, ai_editing_mode);
            assert_eq!(inner, AiEditingMode::Off);
            ai_editing_mode()
        });
        assert_eq!(outer, AiEditingMode::Mechanical);
        assert_eq!(SCOPED_MODE.get(), None);
    }

    #[test]
    fn off_refuses_native_spreadsheets_and_canvases_and_points_to_a_database() {
        for empty in [true, false] {
            assert_eq!(
                create_refusal(AiEditingMode::Off, NativeKind::Spreadsheet, empty),
                Some(NO_SPREADSHEETS)
            );
            assert_eq!(
                create_refusal(AiEditingMode::Off, NativeKind::Canvas, empty),
                Some(NO_CANVASES)
            );
        }
        assert!(NO_SPREADSHEETS.contains("use a database instead"));
        for message in [NO_SPREADSHEETS, NO_CANVASES, SPREADSHEET_NOT_READABLE] {
            for tool in [
                "ReadSpreadsheet",
                "EditSpreadsheet",
                "ReadCanvas",
                "EditCanvas",
            ] {
                assert!(!message.contains(tool), "{message}");
            }
        }
    }

    #[test]
    fn mechanical_and_full_create_native_documents() {
        for mode in [AiEditingMode::Mechanical, AiEditingMode::Full] {
            assert_eq!(create_refusal(mode, NativeKind::Spreadsheet, true), None);
            assert_eq!(create_refusal(mode, NativeKind::Spreadsheet, false), None);
            assert_eq!(create_refusal(mode, NativeKind::Canvas, true), None);
        }
        // A canvas asked for with content is refused either way; where the
        // model edit is not offered the message must not name it.
        let mechanical = create_refusal(AiEditingMode::Mechanical, NativeKind::Canvas, false)
            .expect("a canvas with content is refused");
        assert!(mechanical.contains("ApplyCanvasEdits"));
        assert!(!mechanical.contains("EditCanvas"));
        assert_eq!(
            create_refusal(AiEditingMode::Full, NativeKind::Canvas, false),
            None
        );
    }
}
