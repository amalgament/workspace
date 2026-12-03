//! What a connection may be used for, by construction: reads only to the
//! path templates it declares (GET and HEAD, no body), and writes only as
//! declared operations, each a method and a path template with a plain
//! description and whether it reaches people. A call that matches neither is
//! refused before anything is sent, whatever its words say.
//!
//! A template is a path whose segments are literal text or one `{name}`
//! placeholder; a placeholder matches exactly one non-empty segment of a
//! call's path. A call's path never holds `.` or `..` segments, an encoded
//! slash or backslash, or an empty segment.

#[cfg(test)]
mod test;

use serde_json::Value;

use super::models::{FetchError, FetchMethod, ReadPath, WriteOperation};

/// Most read paths one connection declares.
pub const MAX_READ_PATHS: usize = 50;
/// Most write operations one connection declares.
pub const MAX_OPERATIONS: usize = 50;
/// Longest path template, in bytes.
pub const MAX_TEMPLATE_BYTES: usize = 512;
/// Most segments in a path template.
pub const MAX_TEMPLATE_SEGMENTS: usize = 20;
/// Longest description a person reads, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 200;

/// Query parameter words that ask an API to do something rather than read:
/// a query parameter whose name holds one of them, as the whole name or as
/// one of its words (`action`, `_action`, `sendAction`, `ACTION`), is
/// refused.
pub const ACTION_KEY_WORDS: [&str; 9] = [
    "action",
    "actions",
    "op",
    "operation",
    "method",
    "command",
    "send",
    "trigger",
    "event",
];

/// What a refused query parameter is told.
const QUERY_REFUSAL: &str = "a query parameter may not name a person to reach (such as phone, email or to) or an action to take (such as action, op, method, command, send, trigger or event)";

/// The words of a key: split on anything not a letter or digit, and where a
/// lower-case letter meets an upper-case one (`sendAction`).
fn key_words(key: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut previous_lower = false;
    for c in key.chars() {
        if !c.is_ascii_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            previous_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && previous_lower && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        previous_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        current.push(c.to_ascii_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Whether a query parameter name asks for an action.
pub fn is_action_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let squashed: String = lower.chars().filter(char::is_ascii_alphanumeric).collect();
    ACTION_KEY_WORDS.contains(&squashed.as_str())
        || key_words(key)
            .iter()
            .any(|word| ACTION_KEY_WORDS.contains(&word.as_str()))
        // A suffix glued on without a separator (`sendaction`).
        || ["action", "command", "trigger", "operation"]
            .iter()
            .any(|word| squashed.ends_with(word))
}

/// Whether a query parameter name names a person to reach: a do-not-contact
/// recipient key or one shaped like it.
pub fn is_recipient_key(key: &str) -> bool {
    crm::domain::dnd::outside::is_recipient_key(key)
}

/// Refuse a query that names a person to reach or an action to take.
pub fn check_query(query: Option<&serde_json::Map<String, Value>>) -> Result<(), FetchError> {
    let Some(query) = query else {
        return Ok(());
    };
    if query
        .keys()
        .any(|key| is_recipient_key(key) || is_action_key(key))
    {
        return Err(FetchError::Invalid(QUERY_REFUSAL.to_owned()));
    }
    Ok(())
}

/// Whether a JSON body names a person to reach anywhere in it.
pub fn body_names_recipient(body: &Value) -> bool {
    crm::domain::dnd::outside::names_recipient(body)
}

fn is_placeholder(segment: &str) -> bool {
    segment
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .is_some_and(|name| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

fn literal_ok(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._~:@".contains(c))
}

/// A path template as stored, once it is `/` followed by literal or
/// placeholder segments; the text says what is wrong otherwise.
pub fn check_template(template: &str) -> Result<String, String> {
    let template = template.trim();
    if template.is_empty() || template.len() > MAX_TEMPLATE_BYTES {
        return Err(format!(
            "a path template is 1 to {MAX_TEMPLATE_BYTES} bytes"
        ));
    }
    let Some(rest) = template.strip_prefix('/') else {
        return Err(format!("{template} must start with /"));
    };
    if rest.is_empty() {
        return Ok("/".to_owned());
    }
    let segments: Vec<&str> = rest.split('/').collect();
    if segments.len() > MAX_TEMPLATE_SEGMENTS {
        return Err(format!(
            "a path template has at most {MAX_TEMPLATE_SEGMENTS} segments"
        ));
    }
    for segment in &segments {
        if !(is_placeholder(segment) || literal_ok(segment)) {
            return Err(format!(
                "{template} is not a path template (each part between slashes is plain text or one {{name}}; no empty parts, dots, query or encoded characters)"
            ));
        }
    }
    Ok(template.to_owned())
}

/// Refuse a call's path that could step out of a template: an empty, `.` or
/// `..` segment, or any percent-encoded character.
pub fn check_call_path(path: &str) -> Result<(), FetchError> {
    let refused = || {
        FetchError::Invalid(
            "the path must be plain segments: no empty parts, no . or .., no percent-encoding"
                .to_owned(),
        )
    };
    // No percent-encoding at all: an encoded letter (`s%65nd`) would match
    // a placeholder here while the API decodes it to a literal it was never
    // declared as.
    if path.contains('%') {
        return Err(refused());
    }
    let Some(rest) = path.strip_prefix('/') else {
        return Err(refused());
    };
    if rest.is_empty() {
        return Ok(());
    }
    if rest
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(refused());
    }
    Ok(())
}

/// Whether `path` (already passed by [`check_call_path`]) is an instance of
/// `template`: the same number of segments, each literal equal and each
/// placeholder one non-empty segment.
pub fn template_matches(template: &str, path: &str) -> bool {
    let (Some(template), Some(path)) = (template.strip_prefix('/'), path.strip_prefix('/')) else {
        return false;
    };
    if template.is_empty() || path.is_empty() {
        return template.is_empty() && path.is_empty();
    }
    let wanted: Vec<&str> = template.split('/').collect();
    let given: Vec<&str> = path.split('/').collect();
    wanted.len() == given.len()
        && wanted.iter().zip(&given).all(|(want, got)| {
            if is_placeholder(want) {
                !got.is_empty() && *got != "." && *got != ".."
            } else {
                want == got
            }
        })
}

/// Technical phrases a person never reads in a description, in any case.
pub const TECHNICAL_PHRASES: [&str; 7] = [
    "api key", "token", "endpoint", "webhook", "header", "base url", "path",
];
/// Method names a person never reads in a description, as upper-case words.
pub const METHOD_WORDS: [&str; 6] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"];

/// The first technical word in `text`, if any: a [`TECHNICAL_PHRASES`]
/// phrase in any case, or a [`METHOD_WORDS`] word written in capitals.
pub fn technical_word(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    let lower_words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let phrase = TECHNICAL_PHRASES.iter().find(|phrase| {
        if phrase.contains(' ') {
            lower.contains(*phrase)
        } else {
            // "token" also catches "tokens"; "path" only as its own word.
            lower_words
                .iter()
                .any(|word| word == *phrase || (**phrase != "path" && word.starts_with(*phrase)))
        }
    });
    if let Some(phrase) = phrase {
        return Some(phrase);
    }
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .find_map(|word| METHOD_WORDS.iter().find(|method| **method == word).copied())
}

/// Plain words a person reads: trimmed, 1 to [`MAX_DESCRIPTION_CHARS`]
/// characters, no markup, links or control characters.
fn check_description(description: &str) -> Result<String, String> {
    let description = description.trim();
    let lower = description.to_ascii_lowercase();
    if description.is_empty()
        || description.chars().count() > MAX_DESCRIPTION_CHARS
        || description
            .chars()
            .any(|c| c == '<' || c == '>' || c.is_control())
        || lower.contains("://")
        || lower.contains("www.")
    {
        return Err(format!(
            "a description is plain words of 1 to {MAX_DESCRIPTION_CHARS} characters, with no links or markup"
        ));
    }
    if let Some(word) = technical_word(description) {
        return Err(format!(
            "a description is in plain words a person follows: say what it does without \"{word}\""
        ));
    }
    Ok(description.to_owned())
}

/// A connection's read paths and write operations as stored: each template
/// valid, each description plain words, no repeats, reads not named like a
/// send, writes never GET or HEAD.
pub fn check_access(
    read_paths: &[ReadPath],
    operations: &[WriteOperation],
) -> Result<(Vec<ReadPath>, Vec<WriteOperation>), String> {
    if read_paths.len() > MAX_READ_PATHS {
        return Err(format!(
            "a connection reads at most {MAX_READ_PATHS} kinds of things"
        ));
    }
    if operations.len() > MAX_OPERATIONS {
        return Err(format!(
            "a connection makes at most {MAX_OPERATIONS} kinds of change"
        ));
    }
    let mut reads: Vec<ReadPath> = Vec::with_capacity(read_paths.len());
    for read in read_paths {
        let path = check_template(&read.path)?;
        if crm::domain::dnd::outside::looks_like_send(&path) {
            return Err(format!("{path} must only read from the app"));
        }
        if reads.iter().any(|seen| seen.path == path) {
            return Err(format!("{path} is listed twice"));
        }
        reads.push(ReadPath {
            path,
            description: check_description(&read.description)?,
        });
    }
    let mut writes: Vec<WriteOperation> = Vec::with_capacity(operations.len());
    for operation in operations {
        if operation.method.reads_only() {
            return Err("a change is made with POST, PUT, PATCH or DELETE".to_owned());
        }
        let path = check_template(&operation.path)?;
        if writes
            .iter()
            .any(|seen| seen.method == operation.method && seen.path == path)
        {
            return Err(format!("{} {path} is listed twice", operation.method));
        }
        writes.push(WriteOperation {
            method: operation.method,
            path,
            description: check_description(&operation.description)?,
            reaches_people: operation.reaches_people,
        });
    }
    Ok((reads, writes))
}

/// What a call through a connection is, once it matched what the
/// connection declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchedCall {
    /// A GET or HEAD to a declared read path.
    Read(ReadPath),
    /// A declared write operation.
    Write(WriteOperation),
}

/// What a refused undeclared call is told.
pub const UNDECLARED_READ: &str =
    "this connection does not allow reading that; only what it lists when it was set up";
/// What a refused undeclared change is told.
pub const UNDECLARED_WRITE: &str =
    "this connection does not allow that change; only the changes it lists when it was set up";
/// What a refused change that reaches people is told.
pub const REACHES_PEOPLE_REFUSAL: &str =
    "Nothing was sent. Messaging or texting people through a custom connection isn't available.";

/// Match a call against the connection's declarations: a GET or HEAD to one
/// of its read paths, or exactly one of its operations (method and
/// template). An operation that reaches people is refused here.
pub fn match_call(
    read_paths: &[ReadPath],
    operations: &[WriteOperation],
    method: FetchMethod,
    path: &str,
) -> Result<MatchedCall, FetchError> {
    check_call_path(path)?;
    if method.reads_only() {
        return read_paths
            .iter()
            .find(|read| template_matches(&read.path, path))
            .cloned()
            .map(MatchedCall::Read)
            .ok_or_else(|| FetchError::Undeclared(UNDECLARED_READ.to_owned()));
    }
    let matching: Vec<&WriteOperation> = operations
        .iter()
        .filter(|operation| operation.method == method && template_matches(&operation.path, path))
        .collect();
    // Any declared change this call could be that reaches people refuses
    // it, whatever order they were listed in.
    if matching.iter().any(|operation| operation.reaches_people) {
        return Err(FetchError::ReachesPeople);
    }
    // The most specific template wins: the one with the most literal
    // segments, so `/messages/send` is chosen over `/messages/{id}`.
    let operation = matching
        .into_iter()
        .max_by_key(|operation| {
            operation
                .path
                .split('/')
                .filter(|segment| !is_placeholder(segment))
                .count()
        })
        .cloned()
        .ok_or_else(|| FetchError::Undeclared(UNDECLARED_WRITE.to_owned()))?;
    Ok(MatchedCall::Write(operation))
}
