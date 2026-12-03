//! Delegating code work to a coding agent: the workspace's sandboxed coder by
//! default, an outside agent when asked or for an outside repository.

use crate::types::StaticPrompt;

/// Selection and handoff guidance, included only where the tools are available.
pub static PROMPT: StaticPrompt<'static> = StaticPrompt::borrowed(
    "Coding agents",
    include_str!("coding_agents.txt"),
    "Hand code work to a coding agent, the sandboxed coder working in a code project by default. Pull requests, only for a connected GitHub repository, are ready and CI-passing rather than drafts.",
);
