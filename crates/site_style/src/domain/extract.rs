//! Reading a site's look from its HTML and CSS text. Pure: no fetching.

#[cfg(test)]
mod test;

use std::collections::BTreeMap;

use scraper::{ElementRef, Html, Selector};
use url::Url;

use super::css::{Rule, imports, rules};
use super::models::{ColorRole, ColorUse, CssVariable, ElementStyle, FontUse, SiteLink, SiteStyle};

/// Most stylesheets read for one page.
pub const MAX_STYLESHEETS: usize = 6;
const MAX_COLORS: usize = 12;
const MAX_FONTS: usize = 6;
const MAX_VARIABLES: usize = 30;
const MAX_ELEMENT_STYLES: usize = 6;
const MAX_NAV_LINKS: usize = 12;
const MAX_FOOTER_LINKS: usize = 24;
const MAX_TEXT: usize = 300;
const MAX_LINK_TEXT: usize = 60;

/// Hosts whose stylesheets load web fonts.
const FONT_HOSTS: [&str; 5] = [
    "fonts.googleapis.com",
    "use.typekit.net",
    "fonts.bunny.net",
    "fast.fonts.net",
    "use.fontawesome.com",
];

/// Properties kept for a heading's style.
const HEADING_PROPERTIES: [&str; 8] = [
    "font-family",
    "font-size",
    "font-weight",
    "color",
    "letter-spacing",
    "line-height",
    "text-transform",
    "font-style",
];

/// Properties kept for a button's style.
const BUTTON_PROPERTIES: [&str; 11] = [
    "background",
    "background-color",
    "color",
    "border",
    "border-color",
    "border-radius",
    "padding",
    "font-weight",
    "font-family",
    "text-transform",
    "box-shadow",
];

/// Properties whose values hold colors worth counting.
const COLOR_PROPERTIES: [&str; 8] = [
    "color",
    "background",
    "background-color",
    "border-color",
    "border",
    "fill",
    "outline-color",
    "border-top-color",
];

fn selector(text: &str) -> Option<Selector> {
    Selector::parse(text).ok()
}

fn text_of(element: ElementRef<'_>, limit: usize) -> String {
    let text = element.text().collect::<Vec<_>>().join(" ");
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(limit)
        .collect()
}

fn absolute(base: &Url, href: &str) -> Option<String> {
    let joined = base.join(href.trim()).ok()?;
    matches!(joined.scheme(), "http" | "https").then(|| joined.to_string())
}

/// The stylesheet URLs a page links, in order, at most [`MAX_STYLESHEETS`].
pub fn stylesheet_links(page: &Url, html: &str) -> Vec<Url> {
    let document = Html::parse_document(html);
    let Some(links) = selector("link[rel][href]") else {
        return Vec::new();
    };
    document
        .select(&links)
        .filter(|link| {
            link.value().attr("rel").is_some_and(|rel| {
                rel.split_whitespace()
                    .any(|word| word.eq_ignore_ascii_case("stylesheet"))
            })
        })
        .filter_map(|link| link.value().attr("href"))
        .filter_map(|href| page.join(href).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .take(MAX_STYLESHEETS)
        .collect()
}

/// The colors written in a CSS value.
fn colors_in(value: &str) -> Vec<String> {
    lazy_regex::regex!(r"#[0-9a-fA-F]{3,8}\b|rgba?\([^)]*\)|hsla?\([^)]*\)")
        .find_iter(value)
        .map(|found| found.as_str().to_ascii_lowercase().replace(' ', ""))
        .collect()
}

fn first_color(value: &str) -> Option<String> {
    colors_in(value).into_iter().next()
}

fn is_heading(selector: &str) -> bool {
    selector.split(',').any(|part| {
        let last = part.split_whitespace().last().unwrap_or_default();
        let tag = last.split(['.', ':', '[', '#']).next().unwrap_or_default();
        matches!(tag, "h1" | "h2" | "h3")
    })
}

fn is_button(selector: &str) -> bool {
    let selector = selector.to_ascii_lowercase();
    selector.split(',').any(|part| {
        let last = part.split_whitespace().last().unwrap_or_default();
        (last.starts_with("button")
            || last.contains(".btn")
            || last.contains(".button")
            || last.contains(".cta")
            || last.contains("[type=submit]")
            || last.contains("[type=\"submit\"]"))
            && !last.contains(":hover")
            && !last.contains(":focus")
            && !last.contains(":active")
            && !last.contains(":disabled")
    })
}

fn is_root(selector: &str) -> bool {
    selector
        .split(',')
        .any(|part| matches!(part.trim(), ":root" | "html" | "body" | ":root, body"))
}

fn is_body(selector: &str) -> bool {
    selector
        .split(',')
        .any(|part| matches!(part.trim(), "body" | "html"))
}

fn is_link(selector: &str) -> bool {
    selector
        .split(',')
        .any(|part| matches!(part.trim(), "a" | "a:link"))
}

fn kept(rule: &Rule, properties: &[&str]) -> Vec<String> {
    rule.declarations
        .iter()
        .filter(|(name, _)| properties.contains(&name.as_str()))
        .map(|(name, value)| format!("{name}: {value}"))
        .collect()
}

fn element_styles(
    found: &[Rule],
    wanted: fn(&str) -> bool,
    properties: &[&str],
) -> Vec<ElementStyle> {
    found
        .iter()
        .filter(|rule| wanted(&rule.selector))
        .map(|rule| ElementStyle {
            selector: rule.selector.chars().take(MAX_LINK_TEXT * 2).collect(),
            declarations: kept(rule, properties),
        })
        .filter(|style| !style.declarations.is_empty())
        .take(MAX_ELEMENT_STYLES)
        .collect()
}

fn links_in(base: &Url, document: &Html, scope: &str, limit: usize) -> Vec<SiteLink> {
    let (Some(area), Some(anchor)) = (selector(scope), selector("a[href]")) else {
        return Vec::new();
    };
    let Some(first) = document.select(&area).next() else {
        return Vec::new();
    };
    let mut links: Vec<SiteLink> = Vec::new();
    for link in first.select(&anchor) {
        let text = text_of(link, MAX_LINK_TEXT);
        let Some(href) = link
            .value()
            .attr("href")
            .and_then(|href| absolute(base, href))
        else {
            continue;
        };
        if text.is_empty()
            || links
                .iter()
                .any(|seen| seen.text == text && seen.href == href)
        {
            continue;
        }
        links.push(SiteLink { text, href });
        if links.len() >= limit {
            break;
        }
    }
    links
}

fn attr_of(document: &Html, css: &str, attribute: &str) -> Option<String> {
    let found = selector(css)?;
    document
        .select(&found)
        .find_map(|element| element.value().attr(attribute))
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The most likely logo: an image whose own markup says logo, else the
/// first image in the header or navigation.
fn logo(base: &Url, document: &Html) -> Option<String> {
    let images = selector("img")?;
    let says_logo = |element: &ElementRef<'_>| {
        let value = element.value();
        ["src", "alt", "class", "id"].iter().any(|name| {
            value
                .attr(name)
                .is_some_and(|text| text.to_ascii_lowercase().contains("logo"))
        }) || element
            .ancestors()
            .filter_map(ElementRef::wrap)
            .take(3)
            .any(|parent| {
                ["class", "id"].iter().any(|name| {
                    parent
                        .value()
                        .attr(name)
                        .is_some_and(|text| text.to_ascii_lowercase().contains("logo"))
                })
            })
    };
    let source = |element: ElementRef<'_>| {
        element
            .value()
            .attr("src")
            .or_else(|| element.value().attr("data-src"))
            .and_then(|src| absolute(base, src))
    };
    document
        .select(&images)
        .filter(says_logo)
        .find_map(source)
        .or_else(|| {
            let header = selector("header img, nav img")?;
            document.select(&header).find_map(source)
        })
}

/// A site's look from its page and the stylesheets it loads, each as
/// `(url, text)`.
pub fn extract(page: &Url, html: &str, stylesheets: &[(Url, String)]) -> SiteStyle {
    let document = Html::parse_document(html);
    let mut css_text: Vec<String> = stylesheets.iter().map(|(_, text)| text.clone()).collect();
    if let Some(styles) = selector("style") {
        css_text.extend(
            document
                .select(&styles)
                .map(|style| style.text().collect::<String>()),
        );
    }
    let found: Vec<Rule> = css_text.iter().flat_map(|text| rules(text)).collect();

    let mut style = SiteStyle {
        url: page.to_string(),
        title: selector("title")
            .and_then(|title| document.select(&title).next())
            .map(|title| text_of(title, MAX_TEXT))
            .filter(|title| !title.is_empty()),
        logo_url: logo(page, &document),
        icon_url: attr_of(
            &document,
            "link[rel~=\"icon\"][href], link[rel=\"apple-touch-icon\"][href]",
            "href",
        )
        .and_then(|href| absolute(page, &href)),
        preview_image_url: attr_of(&document, "meta[property=\"og:image\"][content]", "content")
            .and_then(|href| absolute(page, &href)),
        theme_color: attr_of(&document, "meta[name=\"theme-color\"][content]", "content"),
        ..SiteStyle::default()
    };

    // Colors by use, from every declaration that paints something.
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    // Inline styles count too: many builders write colors there.
    let inline: Vec<(String, String)> = selector("[style]")
        .map(|with_style| {
            document
                .select(&with_style)
                .filter_map(|element| element.value().attr("style"))
                .flat_map(|text| rules(&format!("x {{{text}}}")))
                .flat_map(|rule| rule.declarations)
                .collect()
        })
        .unwrap_or_default();
    for (name, value) in found
        .iter()
        .flat_map(|rule| rule.declarations.iter().cloned())
        .chain(inline)
    {
        if COLOR_PROPERTIES.contains(&name.as_str()) || name.starts_with("--") {
            for color in colors_in(&value) {
                *counts.entry(color).or_default() += 1;
            }
        }
    }
    let mut colors: Vec<ColorUse> = counts
        .into_iter()
        .map(|(value, uses)| ColorUse { value, uses })
        .collect();
    colors.sort_by(|a, b| b.uses.cmp(&a.uses).then_with(|| a.value.cmp(&b.value)));
    colors.truncate(MAX_COLORS);
    style.colors = colors;

    // Roles, from the rules that name them.
    let mut roles = Vec::new();
    let mut role = |name: &str, value: Option<String>| {
        if let Some(value) = value
            && !roles
                .iter()
                .any(|existing: &ColorRole| existing.role == name)
        {
            roles.push(ColorRole {
                role: name.to_owned(),
                value,
            });
        }
    };
    for rule in &found {
        let get = |property: &str| {
            rule.declarations
                .iter()
                .rev()
                .find(|(name, _)| name == property)
                .and_then(|(_, value)| first_color(value))
        };
        if is_body(&rule.selector) {
            role(
                "page background",
                get("background-color").or_else(|| get("background")),
            );
            role("text", get("color"));
        }
        if is_link(&rule.selector) {
            role("links", get("color"));
        }
        if is_button(&rule.selector) {
            role(
                "button background",
                get("background-color").or_else(|| get("background")),
            );
            role("button text", get("color"));
        }
        if is_heading(&rule.selector) {
            role("headings", get("color"));
        }
    }
    style.roles = roles;

    // Root custom properties that hold a color or a font.
    style.variables = found
        .iter()
        .filter(|rule| is_root(&rule.selector))
        .flat_map(|rule| rule.declarations.iter())
        .filter(|(name, value)| {
            name.starts_with("--")
                && (first_color(value).is_some()
                    || name.contains("font")
                    || value.contains("sans-serif")
                    || value.contains("serif"))
        })
        .take(MAX_VARIABLES)
        .map(|(name, value)| CssVariable {
            name: name.clone(),
            value: value.chars().take(MAX_TEXT).collect(),
        })
        .collect();

    // Fonts by use, and where each is used.
    let mut fonts: Vec<FontUse> = Vec::new();
    for rule in &found {
        for (name, value) in &rule.declarations {
            if name != "font-family" {
                continue;
            }
            let family = value;
            let family = family.trim().to_owned();
            if family.is_empty() || family.starts_with("var(") || family == "inherit" {
                continue;
            }
            let used_for = if rule.selector == "@font-face" {
                "font file"
            } else if is_body(&rule.selector) {
                "body"
            } else if is_heading(&rule.selector) {
                "headings"
            } else if is_button(&rule.selector) {
                "buttons"
            } else {
                "elsewhere"
            };
            match fonts.iter_mut().find(|font| font.family == family) {
                Some(font) => {
                    font.uses += 1;
                    if !font.used_for.iter().any(|seen| seen == used_for) {
                        font.used_for.push(used_for.to_owned());
                    }
                }
                None => fonts.push(FontUse {
                    family,
                    uses: 1,
                    used_for: vec![used_for.to_owned()],
                }),
            }
        }
    }
    fonts.sort_by(|a, b| b.uses.cmp(&a.uses));
    fonts.truncate(MAX_FONTS);
    style.fonts = fonts;

    // Font stylesheets: linked, preconnected-and-linked, or @imported.
    let mut font_links: Vec<String> = stylesheet_links(page, html)
        .into_iter()
        .chain(
            css_text
                .iter()
                .flat_map(|text| imports(text))
                .filter_map(|href| page.join(&href).ok()),
        )
        .filter(|url| {
            url.host_str()
                .is_some_and(|host| FONT_HOSTS.contains(&host))
        })
        .map(|url| url.to_string())
        .collect();
    font_links.dedup();
    style.font_links = font_links;

    style.headings = element_styles(&found, is_heading, &HEADING_PROPERTIES);
    style.buttons = element_styles(&found, is_button, &BUTTON_PROPERTIES);
    style.nav = links_in(page, &document, "nav", MAX_NAV_LINKS);
    if style.nav.is_empty() {
        style.nav = links_in(page, &document, "header", MAX_NAV_LINKS);
    }
    style.footer = links_in(page, &document, "footer", MAX_FOOTER_LINKS);
    style.footer_text = selector("footer")
        .and_then(|footer| document.select(&footer).next())
        .map(|footer| text_of(footer, MAX_TEXT))
        .filter(|text| !text.is_empty());

    if found.is_empty() {
        style
            .notes
            .push("No CSS could be read; the colors and fonts here are only what the page itself declares.".to_owned());
    }
    style
}
