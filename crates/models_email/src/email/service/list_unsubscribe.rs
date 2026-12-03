//! The one-click unsubscribe headers (RFC 2369 `List-Unsubscribe`, RFC 8058
//! `List-Unsubscribe-Post`) a send carries in its `headers_json`, from the
//! code that made its link to the adapter that writes the message.
//!
//! `headers_json` is an array of one-key objects (`[{"Macro-In-Reply-To":
//! "..."}]`). Only the value this module writes is ever rendered: one
//! `<https://...>` URL with no whitespace, quotes or angle brackets inside,
//! so nothing stored there can add another header.

use serde_json::{Value, json};

#[cfg(test)]
mod test;

/// RFC 2369's header.
pub const LIST_UNSUBSCRIBE: &str = "List-Unsubscribe";
/// RFC 8058's header.
pub const LIST_UNSUBSCRIBE_POST: &str = "List-Unsubscribe-Post";
/// RFC 8058's only value.
pub const ONE_CLICK: &str = "List-Unsubscribe=One-Click";

/// Whether `url` may be written into a header: https, printable ASCII,
/// nothing that ends or splits the `<...>` it goes in.
fn safe_url(url: &str) -> bool {
    url.starts_with("https://")
        && url.len() <= 2_000
        && url
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'<' | b'>' | b'"' | b','))
}

/// `headers` (a send's `headers_json`) with the one-click unsubscribe
/// headers for `url` added, replacing any already there. `headers` is
/// returned unchanged when `url` is not one that may be written.
pub fn with_unsubscribe(headers: Option<Value>, url: &str) -> Option<Value> {
    if !safe_url(url) {
        return headers;
    }
    let mut entries: Vec<Value> = match headers {
        Some(Value::Array(entries)) => entries,
        Some(other) => vec![other],
        None => Vec::new(),
    };
    entries.retain(|entry| {
        entry.as_object().is_none_or(|object| {
            !object.keys().any(|key| {
                key.eq_ignore_ascii_case(LIST_UNSUBSCRIBE)
                    || key.eq_ignore_ascii_case(LIST_UNSUBSCRIBE_POST)
            })
        })
    });
    entries.push(json!({ LIST_UNSUBSCRIBE: format!("<{url}>") }));
    entries.push(json!({ LIST_UNSUBSCRIBE_POST: ONE_CLICK }));
    Some(Value::Array(entries))
}

/// `headers` with `name: value` added, keeping what is there: for headers
/// set on top of others, such as a reply's `Macro-In-Reply-To`.
pub fn with_header(headers: Option<Value>, name: &str, value: &str) -> Value {
    let mut entries: Vec<Value> = match headers {
        Some(Value::Array(entries)) => entries,
        Some(other) => vec![other],
        None => Vec::new(),
    };
    entries.retain(|entry| {
        entry
            .as_object()
            .is_none_or(|object| !object.keys().any(|key| key.eq_ignore_ascii_case(name)))
    });
    entries.push(json!({ name: value }));
    Value::Array(entries)
}

/// The headers to write for a send whose `headers_json` is `headers`:
/// `List-Unsubscribe` (`<url>`) and, with it, `List-Unsubscribe-Post`.
/// Empty when it has none, or one that may not be written.
pub fn headers_to_write(headers: Option<&Value>) -> Vec<(&'static str, String)> {
    let Some(entries) = headers.and_then(Value::as_array) else {
        return Vec::new();
    };
    let value = entries.iter().find_map(|entry| {
        entry.as_object()?.iter().find_map(|(key, value)| {
            key.eq_ignore_ascii_case(LIST_UNSUBSCRIBE)
                .then(|| value.as_str())
                .flatten()
        })
    });
    let Some(url) = value
        .and_then(|value| value.strip_prefix('<'))
        .and_then(|value| value.strip_suffix('>'))
        .filter(|url| safe_url(url))
    else {
        return Vec::new();
    };
    vec![
        (LIST_UNSUBSCRIBE, format!("<{url}>")),
        (LIST_UNSUBSCRIBE_POST, ONE_CLICK.to_owned()),
    ]
}
