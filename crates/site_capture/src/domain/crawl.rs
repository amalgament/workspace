//! Which pages a capture visits: the site's own navigation on the same host,
//! as robots.txt allows.
//!
//! The page the person names is always rendered (they asked for it and
//! control the site); every other page is a crawl and follows robots.txt
//! (RFC 9309): the group for our product token, else `*`; the longest
//! matching `Allow`/`Disallow` wins, `Allow` on a tie; `*` and `$` patterns.
//! A robots.txt that answers 4xx allows everything; one that cannot be read
//! (5xx, no answer) allows nothing beyond the named page.

#[cfg(test)]
mod test;

use std::time::Duration;

use nom::{
    IResult, Parser,
    bytes::complete::{tag_no_case, take_till},
    character::complete::space0,
    sequence::preceded,
};
use url::Url;

use super::limits::MAX_CRAWL_DELAY;
use super::models::PageLink;

/// The name our crawler answers to in robots.txt.
pub const PRODUCT_TOKEN: &str = "amalgamentsitecapture";

/// File endings that are never pages.
const NOT_PAGES: &[&str] = &[
    ".pdf", ".jpg", ".jpeg", ".png", ".gif", ".webp", ".svg", ".zip", ".mp4", ".mov", ".mp3",
    ".doc", ".docx", ".xls", ".xlsx", ".ppt", ".pptx", ".xml", ".json", ".txt", ".ics",
];

/// What robots.txt allows us.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Robots {
    /// Everything (no robots.txt, or a 4xx).
    AllowAll,
    /// Nothing beyond the named page (robots.txt could not be read).
    DisallowAll,
    /// The rules of the group that applies to us.
    Rules {
        /// The group's rules.
        rules: Vec<RuleSet>,
        /// Its `Crawl-delay`, capped.
        delay: Option<Duration>,
    },
}

/// One `Allow` or `Disallow` rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSet {
    allow: bool,
    pattern: String,
}

/// One line of robots.txt that matters.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Agent(String),
    Allow(String),
    Disallow(String),
    Delay(String),
}

fn field<'a>(
    name: &'static str,
) -> impl Parser<&'a str, Output = &'a str, Error = nom::error::Error<&'a str>> {
    preceded(
        (
            tag_no_case(name),
            space0,
            nom::character::complete::char(':'),
            space0,
        ),
        take_till(|c: char| c == '#'),
    )
}

fn line(input: &str) -> IResult<&str, Line> {
    nom::branch::alt((
        field("user-agent").map(|value: &str| Line::Agent(value.trim().to_ascii_lowercase())),
        field("allow").map(|value: &str| Line::Allow(value.trim().to_owned())),
        field("disallow").map(|value: &str| Line::Disallow(value.trim().to_owned())),
        field("crawl-delay").map(|value: &str| Line::Delay(value.trim().to_owned())),
    ))
    .parse(input.trim_start())
}

impl Robots {
    /// What a robots.txt answer allows: `status` is its HTTP status, `None`
    /// when it could not be fetched.
    pub fn from_answer(status: Option<u16>, body: &str) -> Self {
        match status {
            Some(200..=299) => Self::parse(body),
            Some(400..=499) => Self::AllowAll,
            _ => Self::DisallowAll,
        }
    }

    /// Read robots.txt and keep the group for us (or `*`).
    pub fn parse(body: &str) -> Self {
        // Groups: consecutive User-agent lines start a group, which collects
        // rules until the next User-agent line after a rule.
        let mut groups: Vec<(Vec<String>, Vec<RuleSet>, Option<String>)> = Vec::new();
        let mut in_agents = false;
        for raw in body.lines() {
            let Ok((_, parsed)) = line(raw) else {
                continue;
            };
            match parsed {
                Line::Agent(agent) => {
                    if !in_agents {
                        groups.push((Vec::new(), Vec::new(), None));
                    }
                    in_agents = true;
                    if let Some(group) = groups.last_mut() {
                        group.0.push(agent);
                    }
                }
                Line::Allow(pattern) => {
                    in_agents = false;
                    if let Some(group) = groups.last_mut() {
                        group.1.push(RuleSet {
                            allow: true,
                            pattern,
                        });
                    }
                }
                Line::Disallow(pattern) => {
                    in_agents = false;
                    if let Some(group) = groups.last_mut()
                        && !pattern.is_empty()
                    {
                        group.1.push(RuleSet {
                            allow: false,
                            pattern,
                        });
                    }
                }
                Line::Delay(value) => {
                    in_agents = false;
                    if let Some(group) = groups.last_mut() {
                        group.2 = Some(value);
                    }
                }
            }
        }
        let ours = groups
            .iter()
            .find(|(agents, _, _)| agents.iter().any(|agent| agent == PRODUCT_TOKEN))
            .or_else(|| {
                groups
                    .iter()
                    .find(|(agents, _, _)| agents.iter().any(|agent| agent == "*"))
            });
        let Some((_, rules, delay)) = ours else {
            return Self::AllowAll;
        };
        Self::Rules {
            rules: rules.clone(),
            delay: delay
                .as_deref()
                .and_then(|value| value.parse::<f64>().ok())
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                .map(|seconds| Duration::from_secs_f64(seconds).min(MAX_CRAWL_DELAY)),
        }
    }

    /// Whether a crawl may visit `path` (with its query).
    pub fn allows(&self, path: &str) -> bool {
        match self {
            Self::AllowAll => true,
            Self::DisallowAll => false,
            Self::Rules { rules, .. } => {
                let best = rules
                    .iter()
                    .filter(|rule| matches(&rule.pattern, path))
                    .max_by(|a, b| {
                        a.pattern
                            .len()
                            .cmp(&b.pattern.len())
                            .then(a.allow.cmp(&b.allow))
                    });
                best.is_none_or(|rule| rule.allow)
            }
        }
    }

    /// The wait the site asks for between pages, if any.
    pub fn delay(&self) -> Option<Duration> {
        match self {
            Self::Rules { delay, .. } => *delay,
            Self::AllowAll | Self::DisallowAll => None,
        }
    }
}

/// Whether a robots.txt pattern (`*` any run, `$` the end) matches `path`
/// from its start.
fn matches(pattern: &str, path: &str) -> bool {
    let (pattern, anchored) = match pattern.strip_suffix('$') {
        Some(rest) => (rest, true),
        None => (pattern, false),
    };
    let mut pieces = pattern.split('*');
    let Some(first) = pieces.next() else {
        return true;
    };
    let Some(mut rest) = path.strip_prefix(first) else {
        return false;
    };
    let pieces: Vec<&str> = pieces.collect();
    for (index, piece) in pieces.iter().enumerate() {
        let last = index + 1 == pieces.len();
        if last && anchored {
            return rest.ends_with(piece);
        }
        match rest.find(piece) {
            Some(at) => rest = rest.get(at + piece.len()..).unwrap_or_default(),
            None => return false,
        }
    }
    !anchored || rest.is_empty()
}

/// The page address a capture keys on: no fragment, no trailing slash
/// beyond the root.
pub fn normalized(url: &Url) -> Url {
    let mut url = url.clone();
    url.set_fragment(None);
    if url.path().len() > 1 && url.path().ends_with('/') {
        let trimmed = url.path().trim_end_matches('/').to_owned();
        url.set_path(&trimmed);
    }
    url
}

/// The pages to visit after `start`, in order: its navigation links first,
/// then its other links, on the same host, never a file, at most `limit`.
pub fn next_pages(start: &Url, links: &[PageLink], robots: &Robots, limit: usize) -> Vec<Url> {
    let start = normalized(start);
    let mut seen = std::collections::BTreeSet::from([start.to_string()]);
    let ordered = links
        .iter()
        .filter(|link| link.nav)
        .chain(links.iter().filter(|link| !link.nav));
    let mut pages = Vec::new();
    for link in ordered {
        if pages.len() >= limit {
            break;
        }
        let Ok(url) = Url::parse(&link.href) else {
            continue;
        };
        let url = normalized(&url);
        let path = url.path().to_ascii_lowercase();
        let same_host = url.host_str() == start.host_str() && url.scheme() == start.scheme();
        let is_file = NOT_PAGES.iter().any(|ending| path.ends_with(ending));
        let target = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_owned(),
        };
        if !same_host || is_file || !robots.allows(&target) || !seen.insert(url.to_string()) {
            continue;
        }
        pages.push(url);
    }
    pages
}
