//! Patch-style app edits, the way ordinary code edits work: each edit
//! replaces one exact block of one part (html, css, js or the manifest),
//! and its old text must appear exactly once. A change to a large app then
//! sends a few lines instead of the whole script, so a rewrite that drops
//! or garbles code never reaches the saved version.

use schemars::JsonSchema;
use serde::Deserialize;

use crate::domain::models::{AppManifest, AppSource};

/// Most edits one EditApp call applies.
pub const MAX_EDITS: usize = 50;

/// The part of an app an edit changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum EditPart {
    /// The body markup.
    Html,
    /// The stylesheet.
    Css,
    /// The script.
    Js,
    /// The manifest, as the JSON ReadApp returns.
    Manifest,
}

impl EditPart {
    /// The part's name as the tools spell it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Css => "css",
            Self::Js => "js",
            Self::Manifest => "manifest",
        }
    }
}

/// One exact-text replacement.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppEdit {
    /// Which part it changes: "html", "css", "js" or "manifest".
    pub part: EditPart,
    /// The exact text to replace, copied from ReadApp. It must appear exactly
    /// once in that part (after the edits before it), so include enough
    /// surrounding lines to make it unique. For the manifest, copy from its
    /// JSON; spacing between JSON tokens does not matter.
    pub old_text: String,
    /// What replaces it; empty removes the old text.
    #[serde(default)]
    pub new_text: String,
}

/// Why the edits could not be applied, in words the model can act on.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct EditError(pub String);

/// The parts the edits changed; a part no edit names is `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Edited {
    /// The edited markup.
    pub html: Option<String>,
    /// The edited stylesheet.
    pub css: Option<String>,
    /// The edited script.
    pub js: Option<String>,
    /// The edited manifest.
    pub manifest: Option<AppManifest>,
}

/// Apply `edits` in order to `source` and `manifest`, the base version's.
/// Nothing is applied unless every edit applies: the error names the first
/// edit that did not and what to do about it.
pub fn apply_edits(
    edits: &[AppEdit],
    source: &AppSource,
    manifest: &AppManifest,
) -> Result<Edited, EditError> {
    if edits.len() > MAX_EDITS {
        return Err(EditError(format!(
            "send at most {MAX_EDITS} edits in one EditApp call; split the change"
        )));
    }
    let mut html: Option<String> = None;
    let mut css: Option<String> = None;
    let mut js: Option<String> = None;
    let mut manifest_text: Option<String> = None;
    for (index, edit) in edits.iter().enumerate() {
        let slot = match edit.part {
            EditPart::Html => html.get_or_insert_with(|| source.html.clone()),
            EditPart::Css => css.get_or_insert_with(|| source.css.clone()),
            EditPart::Js => js.get_or_insert_with(|| source.js.clone()),
            EditPart::Manifest => manifest_text
                .get_or_insert_with(|| serde_json::to_string(manifest).unwrap_or_default()),
        };
        let (old, new) = match edit.part {
            EditPart::Manifest => (minify_json(&edit.old_text), minify_json(&edit.new_text)),
            _ => (edit.old_text.clone(), edit.new_text.clone()),
        };
        *slot = replace_once(slot, &old, &new).map_err(|problem| {
            EditError(format!("edits[{index}] ({}): {problem}", edit.part.name()))
        })?;
    }
    let manifest = manifest_text
        .map(|text| {
            serde_json::from_str::<AppManifest>(&text).map_err(|error| {
                EditError(format!(
                    "the edited manifest is not a valid manifest ({error}); ReadApp again and \
                     edit whole JSON values"
                ))
            })
        })
        .transpose()?;
    Ok(Edited {
        html,
        css,
        js,
        manifest,
    })
}

/// `text` with the one occurrence of `old` replaced by `new`.
fn replace_once(text: &str, old: &str, new: &str) -> Result<String, &'static str> {
    if old.is_empty() {
        return Err("oldText is empty; copy the exact block to replace from ReadApp");
    }
    let Some(at) = text.find(old) else {
        return Err(
            "oldText was not found. Nothing was saved: ReadApp again and copy the block \
             exactly, spaces and line breaks included",
        );
    };
    // Overlapping matches count too ("aa" is in "aaa" twice), so look again
    // from the character after the first match's start.
    let next = text[at..]
        .char_indices()
        .nth(1)
        .map_or(text.len(), |(offset, _)| at + offset);
    if text[next..].contains(old) {
        return Err(
            "oldText appears more than once. Nothing was saved: include more of the \
             surrounding lines so it appears once",
        );
    }
    let mut out = String::with_capacity(text.len() - old.len() + new.len());
    out.push_str(&text[..at]);
    out.push_str(new);
    out.push_str(&text[at + old.len()..]);
    Ok(out)
}

/// A piece of JSON with the whitespace between tokens removed, as
/// `serde_json::to_string` writes it, so an edit copied from indented JSON
/// still matches. Whitespace inside strings is kept.
fn minify_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    for c in text.chars() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if !c.is_whitespace() {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod test;
