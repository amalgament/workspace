//! The capture script (`outline/script.js`) the browser runs in each page,
//! and reading the outline it leaves in the rendered document.

#[cfg(test)]
mod test;

use scraper::{Html, Selector};
use serde::Deserialize;

use super::limits::{MAX_NAV_LINKS, MAX_PAGE_TEXT_CHARS, MAX_SECTIONS};
use super::models::{AssetKind, PageLink, Section};

/// The script, with [`MARK_PLACEHOLDER`] where the element's name goes.
const SCRIPT: &str = include_str!("outline/script.js");

/// What [`script`] replaces with the render's own element name.
pub const MARK_PLACEHOLDER: &str = "__AMG_MARK__";

/// A fresh, unguessable name for the element one render's outline is left
/// in. It is a secret for the length of one render, not an id, so it is
/// fully random rather than time ordered.
pub fn new_mark() -> String {
    format!("amg-{}", uuid::Uuid::new_v4().simple())
}

/// The script the browser adds to a page, leaving its outline in the
/// element named `mark`.
pub fn script(mark: &str) -> String {
    SCRIPT.replace(MARK_PLACEHOLDER, mark)
}

/// The selector the browser waits for.
pub fn mark_selector(mark: &str) -> String {
    format!("#{mark}")
}

/// One asset the page loads, as the script saw it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SeenAsset {
    /// Its address.
    pub url: String,
    /// What it is.
    pub kind: AssetKind,
}

/// What the script read from a page.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Outline {
    /// The page's address after redirects.
    pub url: String,
    /// Its title.
    pub title: String,
    /// Its meta description.
    pub description: Option<String>,
    /// Its full height.
    pub height: i32,
    /// Its layout width.
    pub width: i32,
    /// Its visible text.
    pub text: String,
    /// Its bands, top to bottom.
    pub sections: Vec<Section>,
    /// Its links.
    pub links: Vec<PageLink>,
    /// Its assets.
    pub assets: Vec<SeenAsset>,
    /// Inline SVG drawings.
    pub inline_svgs: u32,
    /// What went wrong inside the page, when something did.
    pub error: Option<String>,
}

impl Outline {
    /// The navigation links, at most [`MAX_NAV_LINKS`], without repeats.
    pub fn nav(&self) -> Vec<PageLink> {
        let mut seen = std::collections::BTreeSet::new();
        self.links
            .iter()
            .filter(|link| link.nav && seen.insert(link.href.clone()))
            .take(MAX_NAV_LINKS)
            .cloned()
            .collect()
    }

    /// The visible text, cut at [`MAX_PAGE_TEXT_CHARS`].
    pub fn short_text(&self) -> String {
        self.text.chars().take(MAX_PAGE_TEXT_CHARS).collect()
    }
}

/// Why a rendered document carried no outline.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OutlineError {
    /// The script did not finish.
    #[error("the page did not finish loading in the browser")]
    Missing,
    /// What it left could not be read.
    #[error("the page's layout could not be read")]
    Unreadable,
    /// More than one element carries the render's name: something in the
    /// page copied it.
    #[error("the page interfered with reading its layout")]
    Tampered,
}

/// The outline the script left in `document` under `mark`, and the
/// document without it. Only the element with the render's own name counts;
/// a page's element with any other name is page content.
pub fn read(document: &str, mark: &str) -> Result<(Outline, String), OutlineError> {
    let html = Html::parse_document(document);
    let selector =
        Selector::parse(&format!("script[id=\"{mark}\"]")).map_err(|_| OutlineError::Unreadable)?;
    let mut found = html.select(&selector);
    let element = found.next().ok_or(OutlineError::Missing)?;
    if found.next().is_some() {
        return Err(OutlineError::Tampered);
    }
    let json: String = element.text().collect();
    let mut outline: Outline = serde_json::from_str(&json).map_err(|_| OutlineError::Unreadable)?;
    outline.sections.truncate(MAX_SECTIONS);
    Ok((outline, without_mark(document, mark)))
}

/// `document` with the script's element taken out.
fn without_mark(document: &str, mark: &str) -> String {
    let opening = format!("<script type=\"application/json\" id=\"{mark}\">");
    let Some(start) = document.find(&opening) else {
        return document.to_owned();
    };
    let Some(length) = document
        .get(start..)
        .and_then(|rest| rest.find("</script>"))
    else {
        return document.to_owned();
    };
    let end = start + length + "</script>".len();
    let mut kept = String::with_capacity(document.len());
    kept.push_str(document.get(..start).unwrap_or_default());
    kept.push_str(document.get(end..).unwrap_or_default());
    kept
}
