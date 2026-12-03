//! The Macro tools a managed sandbox's coder is listed.
//!
//! Macro's own MCP server lists every workspace tool, with no tool search:
//! about 770 KB of schemas, more than a 200k-token model prompt holds on its
//! own. So a managed sandbox works on direct tools, as the chat AI does
//! (owner decision, 2026-11-27): it is listed the direct starter set, its own
//! core (lookups, skills, team memory, apps and the code-project tools), and
//! the meta-tools `SearchTools`, `DescribeTool` and `CallTool`, which reach
//! every other public tool ([`crate::domain::direct_tools`]). It has no code
//! mode.
//!
//! Only a full listing is cut: one that is already the code-mode surface,
//! or that the cut would leave empty, passes through, except for a direct
//! catalog, which is always cut by name and never carries code mode.
//!
//! Only the listing changes. A `tools/call` on Macro's server passes the same
//! actor, approval, metering and send checks as before, whatever its name.

#[cfg(test)]
mod test;

/// The Macro tools a managed sandbox lists directly beside the direct
/// starter set: finding and reading workspace items, the skills it may be
/// asked to follow, Macro's help about itself, team memory, the app tools,
/// and the code-project tools. Every name is a tool of the public MCP server
/// (`ai_tools::AiHost::Mcp`); the harness's tests pin that and the size of
/// the listing.
pub const MANAGED_SANDBOX_MACRO_TOOLS: &[&str] = &[
    "ContentSearch",
    "ListEntities",
    "ListSkills",
    "NameSearch",
    "ReadAgentSession",
    "ReadContent",
    "ReadMetadata",
    "ReadSkill",
    "SearchSkills",
    "SelfKnowledge",
    // Team memory: what the team already knows about its business, read at
    // the start of a session, and the facts the coder learns, proposed for
    // an admin to accept.
    "ReadTeamMemory",
    "ProposeTeamMemory",
    // Apps: the screens people open in the workspace. Without these a coder
    // asked for an app saves source files nobody can open. Each description
    // carries the app contract (the `workspace` bridge, the manifest, the
    // theme kit).
    "CreateApp",
    "EditApp",
    "ReadApp",
    // Code projects, where they are enabled: the coder's default place to
    // save and propose work, listed whole so it never searches for them.
    // Each keeps its own rules (no tool publishes or
    // approves; main changes only through a merge).
    "CreateCodeProject",
    "CreateDraft",
    "DiffProject",
    "DropDraft",
    "ListCodeProjects",
    "ListFiles",
    "MergeDraft",
    "ProjectHistory",
    "ReadFiles",
    "RestoreProject",
    "WriteFiles",
];

/// The Macro tools an opencode chat runner lists directly: a managed
/// sandbox's ([`MANAGED_SANDBOX_MACRO_TOOLS`]) and the app and dashboard tools
/// a chat needs, none of which the code-mode SDK has. A runner reaches every
/// other workspace tool through code mode on its internal server.
pub const RUNNER_MACRO_TOOLS: &[&str] = &[
    "ListApps",
    // Using an app the way its buttons do (the code-mode SDK has no apps).
    "ListAppActions",
    "RunAppAction",
    "CreateDashboard",
    "ListDashboards",
    "ReadDashboard",
    "UpdateDashboard",
];

/// The request header a client sends on Macro's route to be listed a
/// compact catalog ([`MacroCatalog::Runner`]) instead of the full one. It
/// only ever narrows the listing; every call is checked as before.
pub const COMPACT_CATALOG_HEADER: &str = "x-amalgament-catalog";

/// The value of [`COMPACT_CATALOG_HEADER`] that asks for the runner catalog.
pub const COMPACT_CATALOG_RUNNER: &str = "runner";

/// The value of [`COMPACT_CATALOG_HEADER`] that asks for the direct
/// catalog ([`MacroCatalog::Direct`]): an opencode chat runner whose
/// `tools` mode is `direct` (experiment, off by default).
pub const COMPACT_CATALOG_DIRECT: &str = "direct";

/// The tool whose presence says Macro's server already answered with its
/// code-mode surface (`ExecuteCode`, `DescribeCodeTools`, `ReadCodeDocs`),
/// which is small and reaches every other tool itself.
const CODE_MODE_ENTRYPOINT: &str = "ExecuteCode";

/// Which of Macro's tools a listing of its server keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacroCatalog {
    /// Every tool the server lists.
    Full,
    /// [`crate::domain::direct_tools::DIRECT_STARTER_TOOLS`] and
    /// [`MANAGED_SANDBOX_MACRO_TOOLS`], cut from a full listing; the egress
    /// lists the meta-tools beside them, as for [`Self::Direct`].
    ManagedSandbox,
    /// [`MANAGED_SANDBOX_MACRO_TOOLS`] and [`RUNNER_MACRO_TOOLS`], cut from a
    /// full listing, for a client that asked with [`COMPACT_CATALOG_HEADER`].
    Runner,
    /// [`crate::domain::direct_tools::DIRECT_STARTER_TOOLS`], cut from a
    /// full listing, for a client that asked with [`COMPACT_CATALOG_HEADER`]
    /// set to [`COMPACT_CATALOG_DIRECT`]; the egress lists the meta-tools
    /// beside them (`SearchTools`, `DescribeTool`, `CallTool`).
    Direct,
}

impl MacroCatalog {
    /// The catalog a client asked for with [`COMPACT_CATALOG_HEADER`], if
    /// any. Asking only ever narrows a listing.
    #[must_use]
    pub fn requested(header: Option<&str>) -> Option<Self> {
        match header.map(str::trim) {
            Some(COMPACT_CATALOG_RUNNER) => Some(Self::Runner),
            Some(COMPACT_CATALOG_DIRECT) => Some(Self::Direct),
            _ => None,
        }
    }

    /// Whether this catalog reaches the rest of the public tools through the
    /// meta-tools, which the egress lists and answers.
    #[must_use]
    pub fn is_direct(self) -> bool {
        matches!(self, Self::Direct | Self::ManagedSandbox)
    }

    /// Whether this catalog's listing keeps the tool named `tool`, by name
    /// (the meta-tools aside): what a direct caller may call by name.
    /// `Full` keeps every tool.
    #[must_use]
    pub fn lists(self, tool: &str) -> bool {
        if crate::domain::direct_tools::is_code_mode(tool) {
            return self == Self::Full;
        }
        let starter = crate::domain::direct_tools::DIRECT_STARTER_TOOLS.contains(&tool);
        match self {
            Self::Full => true,
            Self::Direct => starter,
            Self::ManagedSandbox => starter || MANAGED_SANDBOX_MACRO_TOOLS.contains(&tool),
            Self::Runner => {
                MANAGED_SANDBOX_MACRO_TOOLS.contains(&tool) || RUNNER_MACRO_TOOLS.contains(&tool)
            }
        }
    }

    /// Cut `tools`, the server's answer to `tools/list`, to this catalog.
    ///
    /// Only a full listing is cut. A listing that is already the code-mode
    /// surface passes through unchanged, and so does one the cut would
    /// leave empty: a sandbox is never handed no Macro tools at all.
    pub fn cut(self, tools: &mut Vec<serde_json::Value>) {
        if self == Self::Full {
            return;
        }
        // A direct catalog never carries code mode: it is cut by name
        // whatever the server answered, and may be left with only the
        // meta-tools the egress lists beside it.
        if !self.is_direct() && tools.iter().any(|tool| name(tool) == CODE_MODE_ENTRYPOINT) {
            return;
        }

        let core: Vec<serde_json::Value> = tools
            .iter()
            .filter(|tool| {
                let name = name(tool);
                let starter = crate::domain::direct_tools::DIRECT_STARTER_TOOLS.contains(&name);
                match self {
                    Self::Full => true,
                    Self::Direct => starter,
                    Self::ManagedSandbox => starter || MANAGED_SANDBOX_MACRO_TOOLS.contains(&name),
                    Self::Runner => {
                        MANAGED_SANDBOX_MACRO_TOOLS.contains(&name)
                            || RUNNER_MACRO_TOOLS.contains(&name)
                    }
                }
            })
            .cloned()
            .collect();
        if core.is_empty() && !self.is_direct() {
            tracing::warn!(
                listed = tools.len(),
                "Macro's listing has none of a managed sandbox's core tools; passing it through"
            );
            return;
        }
        *tools = core;
    }
}

/// A listed tool's name; empty when it has none.
fn name(tool: &serde_json::Value) -> &str {
    tool["name"].as_str().unwrap_or_default()
}
