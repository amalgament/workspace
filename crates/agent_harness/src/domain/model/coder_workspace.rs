//! What a sandboxed coder session is told about its working folder.
//!
//! The folder is a clone of the session's code project, a GitHub repository,
//! or nothing. A code project takes no git pushes (the egress refuses them),
//! so the agent is told up front how its work is kept.

use crate::domain::ports::CodeProjectChoice;

#[cfg(test)]
mod test;

/// `instructions` followed by what the working folder holds: the code
/// project it is a copy of, or that it starts empty.
pub fn with_workspace_note(
    instructions: Option<String>,
    project: Option<&CodeProjectChoice>,
) -> Option<String> {
    let note = match project {
        Some(project) => format!(
            "Your working folder is a copy of the code project \"{}\" (id {}). \
             git push is not available for it. To keep changes, open a draft with \
             CreateDraft and save your files to it with WriteFiles. When the \
             person asks to save or keep the change, merge it with MergeDraft; \
             otherwise tell them the draft is ready to review. Never put secrets \
             in code.",
            project.name.replace(['"', '\n', '\r'], " "),
            project.id
        ),
        None => "Your working folder starts empty. To keep what you build, create a \
                 code project with CreateCodeProject and save your files to it with \
                 WriteFiles. Never put secrets in code."
            .to_owned(),
    };
    Some(match instructions {
        Some(instructions) if !instructions.trim().is_empty() => {
            format!("{instructions}\n\n{note}")
        }
        _ => note,
    })
}
