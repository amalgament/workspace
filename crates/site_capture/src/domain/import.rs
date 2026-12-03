//! Turning a capture into the starting point of an app or a site project,
//! from the rendered documents (what the browser built, after the site's own
//! scripts ran), so every characteristic is kept.
//!
//! Both drop the site's scripts (the rendered document is already what they
//! built; running them again would build it twice) and make every address
//! absolute.
//!
//! - An app keeps the page's body and every stylesheet as one CSS part. Its
//!   images load from the site's own hosts (declared in `imageHosts`); web
//!   fonts and links do not work inside the app frame.
//! - A site project keeps every page as `site/<path>/index.html`, each
//!   stylesheet under `site/assets/css/`, and copies the site's images,
//!   icons and fonts under `site/assets/`, so it serves as the site did.

#[cfg(test)]
mod test;

use std::collections::BTreeMap;

use scraper::{Html, Selector};
use url::Url;

use super::models::{AssetKind, SiteCapture};
use super::ports::{NewSiteApp, ProjectFile, StoredCapture};

/// Most bytes in one part (html or css) of an app.
pub const MAX_APP_PART_BYTES: usize = 256 * 1024;
/// Most image hosts an app may declare.
pub const MAX_APP_IMAGE_HOSTS: usize = 10;
/// Largest file a site project takes.
pub const MAX_PROJECT_FILE_BYTES: usize = 5 * 1024 * 1024;

/// Why an import could not be made, in plain words.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImportError {
    /// No such page in the capture.
    #[error("the capture has no page {0}")]
    NoPage(usize),
    /// The page is too big for an app.
    #[error(
        "the page's {part} is {size} KB, more than an app holds ({max} KB). Import it as a site \
         project instead (target codeProject), or rebuild it as an app from the capture."
    )]
    TooBigForApp {
        /// `html` or `css`.
        part: &'static str,
        /// Its size in KB.
        size: usize,
        /// The most an app holds, in KB.
        max: usize,
    },
}

/// Elements taken out whole: scripts (HTML or SVG), what only shows when
/// scripts are off, embedded documents and plugins (which run their own
/// code), and refresh tags (handled in [`inert_element`]).
const DROPPED_ELEMENTS: &[&str] = &[
    "script", "noscript", "iframe", "frame", "frameset", "object", "embed", "applet", "portal",
];

/// Whether an attribute value is an address that runs code when followed
/// or loaded. Read as a browser reads a URL: tabs and newlines anywhere are
/// ignored, as are leading and trailing spaces and control characters.
fn runs_code(value: &str) -> bool {
    let cleaned: String = value
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let lower = cleaned
        .trim_matches(|c: char| c <= ' ')
        .to_ascii_lowercase();
    ["javascript:", "vbscript:", "data:text/html"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
}

/// Whether an element is taken out of an imported document.
fn inert_element(element: &scraper::node::Element) -> bool {
    let name = element.name();
    DROPPED_ELEMENTS
        .iter()
        .any(|dropped| name.eq_ignore_ascii_case(dropped))
        || (name.eq_ignore_ascii_case("meta")
            && element
                .attr("http-equiv")
                .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("refresh")))
}

/// Take everything that runs code out of a document, so an imported copy
/// never runs the site's code (the rendered document is already what its
/// scripts built). The document is parsed as a browser would, and taken out
/// are: the elements in [`DROPPED_ELEMENTS`] and refresh tags; every event
/// handler attribute (`on…`) and `srcdoc`; and every attribute whose value
/// is a `javascript:`, `vbscript:` or `data:text/html` address (links, form
/// actions, SVG animation values and the like).
pub fn without_scripts(html: &str) -> String {
    let mut document = Html::parse_document(html);
    let elements: Vec<_> = document
        .root_element()
        .descendants()
        .filter(|node| node.value().is_element())
        .map(|node| node.id())
        .collect();
    for id in elements {
        let Some(mut node) = document.tree.get_mut(id) else {
            continue;
        };
        let scraper::Node::Element(element) = node.value() else {
            continue;
        };
        if inert_element(element) {
            node.detach();
            continue;
        }
        element.attrs.retain(|name, value| {
            let local = name.local.as_ref().to_ascii_lowercase();
            !(local.starts_with("on") || local == "srcdoc" || runs_code(value))
        });
    }
    document.html()
}

fn absolute(value: &str, base: &Url) -> Option<String> {
    let value = value.trim();
    let lower = value.to_ascii_lowercase();
    let keep = value.is_empty()
        || value.starts_with('#')
        || ["data:", "mailto:", "tel:", "javascript:", "about:"]
            .iter()
            .any(|scheme| lower.starts_with(scheme));
    if keep {
        return None;
    }
    base.join(value).ok().map(|url| url.to_string())
}

/// Every `url(...)` in `css` made absolute against `base`.
pub fn absolute_css(css: &str, base: &Url) -> String {
    lazy_regex::regex!(r#"url\(\s*(['"]?)([^'")]+)['"]?\s*\)"#)
        .replace_all(css, |caps: &lazy_regex::Captures<'_>| {
            let value = caps.get(2).map_or("", |m| m.as_str());
            match absolute(value, base) {
                Some(url) => format!("url(\"{url}\")"),
                None => caps.get(0).map_or("", |m| m.as_str()).to_owned(),
            }
        })
        .into_owned()
}

/// Every `src`, `href`, `poster` and `srcset` address and inline `url(...)`
/// in `html` made absolute against `base`.
pub fn absolute_html(html: &str, base: &Url) -> String {
    let html = lazy_regex::regex!(r#"(?i)\b(src|href|poster)\s*=\s*"([^"]*)""#).replace_all(
        html,
        |caps: &lazy_regex::Captures<'_>| {
            let name = caps.get(1).map_or("", |m| m.as_str());
            let value = caps.get(2).map_or("", |m| m.as_str());
            match absolute(&value.replace("&amp;", "&"), base) {
                Some(url) => format!("{name}=\"{}\"", url.replace('&', "&amp;")),
                None => caps.get(0).map_or("", |m| m.as_str()).to_owned(),
            }
        },
    );
    let html = lazy_regex::regex!(r#"(?i)\bsrcset\s*=\s*"([^"]*)""#).replace_all(
        &html,
        |caps: &lazy_regex::Captures<'_>| {
            let value = caps.get(1).map_or("", |m| m.as_str());
            let candidates: Vec<String> = value
                .split(',')
                .map(|candidate| {
                    let mut parts = candidate.split_whitespace();
                    let address = parts.next().unwrap_or_default();
                    let descriptor: Vec<&str> = parts.collect();
                    let address = absolute(address, base).unwrap_or_else(|| address.to_owned());
                    if descriptor.is_empty() {
                        address
                    } else {
                        format!("{address} {}", descriptor.join(" "))
                    }
                })
                .collect();
            format!("srcset=\"{}\"", candidates.join(", "))
        },
    );
    absolute_css(&html, base)
}

/// The body's markup and the document's own `<style>` blocks.
fn body_and_styles(document: &str) -> (String, String) {
    let html = Html::parse_document(document);
    let body = Selector::parse("body")
        .ok()
        .and_then(|selector| html.select(&selector).next().map(|body| body.inner_html()))
        .unwrap_or_default();
    let styles = Selector::parse("style")
        .map(|selector| {
            html.select(&selector)
                .map(|style| style.text().collect::<String>())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    (body, styles)
}

/// The stylesheets a document links, in order.
fn linked_stylesheets(document: &str, base: &Url) -> Vec<String> {
    let html = Html::parse_document(document);
    let Ok(selector) = Selector::parse("link[rel~='stylesheet'][href]") else {
        return Vec::new();
    };
    html.select(&selector)
        .filter_map(|link| link.value().attr("href"))
        .filter_map(|href| absolute(href, base))
        .collect()
}

fn page_url(capture: &SiteCapture, page: usize) -> Result<Url, ImportError> {
    capture
        .pages
        .get(page)
        .and_then(|page| Url::parse(&page.url).ok())
        .ok_or(ImportError::NoPage(page + 1))
}

/// An app made from one captured page, and what it will not do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppImport {
    /// The app.
    pub app: NewSiteApp,
    /// What the app will not do as the site did, in plain words.
    pub notes: Vec<String>,
}

/// An app from page `page` (from 0) of `stored`.
pub fn app_from(stored: &StoredCapture, page: usize, name: &str) -> Result<AppImport, ImportError> {
    let base = page_url(&stored.capture, page)?;
    let document = stored
        .documents
        .get(page)
        .ok_or(ImportError::NoPage(page + 1))?;
    let (body, inline_styles) = body_and_styles(&without_scripts(document));
    let html = absolute_html(&body, &base);

    let sheets: BTreeMap<&str, &str> = stored
        .stylesheets
        .iter()
        .map(|(url, text)| (url.as_str(), text.as_str()))
        .collect();
    let mut css = String::new();
    for link in linked_stylesheets(document, &base) {
        if let (Some(text), Ok(sheet_base)) = (sheets.get(link.as_str()), Url::parse(&link)) {
            css.push_str(&absolute_css(text, &sheet_base));
            css.push('\n');
        }
    }
    css.push_str(&absolute_css(&inline_styles, &base));

    for (part, text) in [("html", &html), ("css", &css)] {
        if text.len() > MAX_APP_PART_BYTES {
            return Err(ImportError::TooBigForApp {
                part,
                size: text.len() / 1024,
                max: MAX_APP_PART_BYTES / 1024,
            });
        }
    }

    let mut hosts: Vec<String> = stored
        .capture
        .assets
        .iter()
        .filter(|asset| {
            matches!(
                asset.kind,
                AssetKind::Image | AssetKind::Svg | AssetKind::Icon
            )
        })
        .filter_map(|asset| Url::parse(&asset.url).ok())
        .filter_map(|url| url.host_str().map(str::to_owned))
        .collect();
    hosts.sort();
    hosts.dedup();
    let mut notes = vec![
        "Web fonts do not load inside an app, so text shows in a close fallback font.".to_owned(),
        "Links still point at the original site, and its scripts (menus that open, sliders, \
         forms) do not run: rebuild what should work with EditApp."
            .to_owned(),
    ];
    if hosts.len() > MAX_APP_IMAGE_HOSTS {
        notes.push(format!(
            "Images come from {} hosts; an app declares at most {MAX_APP_IMAGE_HOSTS}, so images \
             from the others do not show.",
            hosts.len()
        ));
        hosts.truncate(MAX_APP_IMAGE_HOSTS);
    }
    Ok(AppImport {
        app: NewSiteApp {
            name: name.to_owned(),
            html,
            css,
            image_hosts: hosts,
        },
        notes,
    })
}

/// A site project's files before its assets are copied: each page and
/// stylesheet with absolute addresses, and the assets to copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectPlan {
    /// Text files by project path.
    pub texts: Vec<(String, String)>,
    /// Assets to copy: their address and project path.
    pub assets: Vec<(String, String)>,
    /// Stylesheets by address and project path, linked locally.
    pub stylesheets: Vec<(String, String)>,
}

/// The project path a page is served from.
pub fn page_path(url: &Url) -> String {
    let path = url.path().trim_matches('/');
    let safe: String = path
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if safe.is_empty() {
        "site/index.html".to_owned()
    } else {
        format!("site/{safe}/index.html")
    }
}

/// A file name for an asset, unique by its place in the capture.
fn asset_path(index: usize, url: &Url, kind: AssetKind) -> String {
    let last = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .filter(|segment| !segment.is_empty())
        .unwrap_or("file");
    let safe: String = last
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(60)
        .collect();
    let folder = match kind {
        AssetKind::Font => "fonts",
        AssetKind::Stylesheet => "css",
        AssetKind::Image | AssetKind::Svg | AssetKind::Icon | AssetKind::Video => "images",
    };
    format!("site/assets/{folder}/{index:03}-{safe}")
}

/// Plan a site project from every page of `stored`.
pub fn project_plan(stored: &StoredCapture) -> Result<ProjectPlan, ImportError> {
    let mut texts = Vec::new();
    for (index, document) in stored.documents.iter().enumerate() {
        let base = page_url(&stored.capture, index)?;
        texts.push((
            page_path(&base),
            absolute_html(&without_scripts(document), &base),
        ));
    }
    let mut stylesheets = Vec::new();
    for (index, (url, text)) in stored.stylesheets.iter().enumerate() {
        let Ok(base) = Url::parse(url) else {
            continue;
        };
        let path = asset_path(index, &base, AssetKind::Stylesheet);
        texts.push((path.clone(), absolute_css(text, &base)));
        stylesheets.push((url.clone(), path));
    }
    let assets = stored
        .capture
        .assets
        .iter()
        .enumerate()
        .filter(|(_, asset)| asset.kind.is_downloaded() && asset.kind != AssetKind::Stylesheet)
        .filter(|(_, asset)| asset.file_id.is_some())
        .filter_map(|(index, asset)| {
            let url = Url::parse(&asset.url).ok()?;
            Some((asset.url.clone(), asset_path(index, &url, asset.kind)))
        })
        .collect();
    Ok(ProjectPlan {
        texts,
        assets,
        stylesheets,
    })
}

/// The project's files: every text with the copied assets and stylesheets
/// pointed at their local paths (served from the site's root), then the
/// copied assets.
pub fn project_files(
    plan: ProjectPlan,
    copied: Vec<(String, String, Vec<u8>)>,
) -> Vec<ProjectFile> {
    let mut local: Vec<(String, String)> = plan
        .stylesheets
        .iter()
        .map(|(url, path)| (url.clone(), served(path)))
        .chain(
            copied
                .iter()
                .map(|(url, path, _)| (url.clone(), served(path))),
        )
        .collect();
    // Longer addresses first, so one that starts another is not cut short.
    local.sort_by(|a, b| b.0.len().cmp(&a.0.len()));

    let mut files: Vec<ProjectFile> = plan
        .texts
        .into_iter()
        .map(|(path, mut text)| {
            for (url, served) in &local {
                text = text.replace(url.as_str(), served);
                let escaped = url.replace('&', "&amp;");
                if escaped != *url {
                    text = text.replace(escaped.as_str(), served);
                }
            }
            ProjectFile {
                path,
                bytes: text.into_bytes(),
            }
        })
        .collect();
    files.extend(
        copied
            .into_iter()
            .map(|(_, path, bytes)| ProjectFile { path, bytes }),
    );
    files
}

/// Where a project path is served: `site/` is the root.
fn served(path: &str) -> String {
    format!("/{}", path.strip_prefix("site/").unwrap_or(path))
}
