//! A forgiving CSS reader: style rules (selector and declarations), with
//! `@media`/`@supports`/`@layer` blocks read through and `@font-face` kept.
//! Anything it can't read is skipped, never an error: a site's look is read
//! from whatever parses.

#[cfg(test)]
mod test;

use nom::branch::alt;
use nom::bytes::complete::{tag, take_until, take_while, take_while1};
use nom::combinator::{map, rest};
use nom::sequence::{delimited, preceded, terminated};
use nom::{IResult, Parser};

/// One style rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// The selector list as written (`@font-face` for a font face).
    pub selector: String,
    /// Property (lower case) and value pairs, in order.
    pub declarations: Vec<(String, String)>,
}

/// At-rules whose block holds more rules.
const NESTING: [&str; 4] = ["@media", "@supports", "@layer", "@container"];
/// Most rules read from one stylesheet.
const MAX_RULES: usize = 20_000;

/// Remove `/* ... */` comments.
fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut input = css;
    loop {
        let found: IResult<&str, &str> = take_until("/*").parse(input);
        match found {
            Ok((after, before)) => {
                out.push_str(before);
                let skipped: IResult<&str, &str> = preceded(
                    tag("/*"),
                    alt((terminated(take_until("*/"), tag("*/")), rest)),
                )
                .parse(after);
                match skipped {
                    Ok((next, _)) => input = next,
                    Err(_) => break,
                }
            }
            Err(_) => {
                out.push_str(input);
                break;
            }
        }
    }
    out
}

/// The text of a `{ ... }` block starting at `input` (which begins with
/// `{`), respecting nested braces and quoted strings, and what follows it.
fn block(input: &str) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for (index, character) in input.char_indices() {
        match (quote, character) {
            (Some(open), c) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(character),
            (None, '{') => depth += 1,
            (None, '}') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let inner = input.get(1..index)?;
                    let after = input.get(index + 1..)?;
                    return Some((inner, after));
                }
            }
            _ => {}
        }
    }
    None
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// `name: value` declarations from a block's text. Semicolons inside
/// parentheses or quotes (`url(data:...;base64,...)`) don't end a value.
fn declarations(body: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut input = body;
    while !input.trim().is_empty() {
        let parsed: IResult<&str, &str> = delimited(
            take_while(char::is_whitespace),
            take_while1(is_name_char),
            (take_while(char::is_whitespace), tag(":")),
        )
        .parse(input);
        let Ok((after, name)) = parsed else {
            // Not a declaration: skip to the next one.
            match input.find(';') {
                Some(at) => {
                    input = input.get(at + 1..).unwrap_or_default();
                    continue;
                }
                None => break,
            }
        };
        let (value, next) = value_until_semicolon(after);
        let value = value.trim().trim_end_matches("!important").trim();
        if !value.is_empty() {
            found.push((name.to_ascii_lowercase(), value.to_owned()));
        }
        input = next;
    }
    found
}

fn value_until_semicolon(input: &str) -> (&str, &str) {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for (index, character) in input.char_indices() {
        match (quote, character) {
            (Some(open), c) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(character),
            (None, '(') => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            (None, ';') if depth == 0 => {
                return (
                    input.get(..index).unwrap_or_default(),
                    input.get(index + 1..).unwrap_or_default(),
                );
            }
            _ => {}
        }
    }
    (input, "")
}

/// Every style rule in `css`.
pub fn rules(css: &str) -> Vec<Rule> {
    let css = strip_comments(css);
    let mut found = Vec::new();
    read_rules(&css, &mut found);
    found
}

fn read_rules(css: &str, found: &mut Vec<Rule>) {
    let mut input = css;
    while found.len() < MAX_RULES {
        input = input.trim_start();
        if input.is_empty() {
            break;
        }
        // A selector or at-rule prelude runs to the first `{` or `;`.
        let prelude: IResult<&str, &str> =
            map(take_while(|c| c != '{' && c != ';'), str::trim).parse(input);
        let Ok((after, prelude)) = prelude else {
            break;
        };
        if let Some(next) = after.strip_prefix(';') {
            // `@import url(...);` and other bodiless at-rules.
            input = next;
            continue;
        }
        let Some((body, next)) = block(after) else {
            break;
        };
        input = next;
        let at = prelude
            .split(|c: char| c.is_whitespace() || c == '(')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if NESTING.contains(&at.as_str()) {
            read_rules(body, found);
        } else if at == "@font-face" {
            found.push(Rule {
                selector: "@font-face".to_owned(),
                declarations: declarations(body),
            });
        } else if !prelude.starts_with('@') && !prelude.is_empty() {
            found.push(Rule {
                selector: prelude.split_whitespace().collect::<Vec<_>>().join(" "),
                declarations: declarations(body),
            });
        }
    }
}

/// The `@import` URLs in `css`, as written.
pub fn imports(css: &str) -> Vec<String> {
    let css = strip_comments(css);
    css.split(';')
        .filter_map(|statement| {
            statement
                .find("@import")
                .and_then(|at| statement.get(at + "@import".len()..))
        })
        .filter_map(|target| {
            let target = target.trim();
            let target = target
                .strip_prefix("url(")
                .and_then(|inner| inner.split(')').next())
                .unwrap_or_else(|| target.split_whitespace().next().unwrap_or_default());
            let target = target.trim().trim_matches(|c| c == '"' || c == '\'');
            (!target.is_empty()).then(|| target.to_owned())
        })
        .collect()
}
