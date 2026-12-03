//! Where in an app's script a call sits, in words the owner knows: the
//! event handler or the named function whose body holds it, such as "the
//! submit handler on form" or "function loadEntries". A plain text scan,
//! like the rest of `visitor_reach`: braces in strings and comments count,
//! so it only names a place when one is clear and never decides anything.
//!
//! The web Publish card runs the same scan
//! (`apps/web/src/features/block-app/core/call-sites.ts`); change both
//! together.

/// Longest element expression named, such as `document.getElementById('x')`.
const MAX_TARGET_CHARS: usize = 80;

/// A place a block of code starts: where its text begins, and its words.
struct Opening {
    at: usize,
    words: String,
}

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

/// The identifier that ends just before `end`, if any.
fn name_before(js: &[u8], end: usize) -> Option<(usize, &str)> {
    let mut start = end;
    while start > 0 && is_name_byte(js[start - 1]) {
        start -= 1;
    }
    if start == end {
        return None;
    }
    std::str::from_utf8(&js[start..end])
        .ok()
        .map(|name| (start, name))
}

/// The element expression before `.addEventListener`: names and dots, and
/// whole `(...)` groups, as in `document.querySelector('#send')`.
fn target_before(js: &[u8], end: usize) -> Option<String> {
    let mut start = end;
    while start > 0 {
        let byte = js[start - 1];
        if is_name_byte(byte) || byte == b'.' {
            start -= 1;
            continue;
        }
        if byte != b')' {
            break;
        }
        // Step back over one balanced group.
        let mut depth = 0_usize;
        let mut at = start;
        while at > 0 {
            at -= 1;
            match js[at] {
                b')' => depth += 1,
                b'(' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        if depth != 0 {
            break;
        }
        start = at;
    }
    let target = std::str::from_utf8(&js[start..end]).ok()?.trim_matches('.');
    (!target.is_empty() && target.len() <= MAX_TARGET_CHARS).then(|| target.to_owned())
}

/// The quoted text that starts at `at` (after spaces), as in `'submit'`.
fn quoted_at(js: &[u8], mut at: usize) -> Option<&str> {
    while at < js.len() && js[at].is_ascii_whitespace() {
        at += 1;
    }
    let quote = *js.get(at)?;
    if !matches!(quote, b'\'' | b'"' | b'`') {
        return None;
    }
    let rest = &js[at + 1..];
    let close = rest.iter().position(|&byte| byte == quote)?;
    std::str::from_utf8(&rest[..close]).ok()
}

/// Whether `value` starts with `(...) =>`.
fn is_arrow_with_parameters(value: &str) -> bool {
    if !value.starts_with('(') {
        return false;
    }
    let mut depth = 0_usize;
    for (at, byte) in value.bytes().enumerate() {
        match byte {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return value[at + 1..].trim_start().starts_with("=>");
                }
            }
            _ => {}
        }
    }
    false
}

/// Every handler and named function the script opens, in order.
fn openings(js: &str) -> Vec<Opening> {
    let bytes = js.as_bytes();
    let mut found = Vec::new();

    const LISTENER: &str = ".addEventListener(";
    for (at, _) in js.match_indices(LISTENER) {
        let event = quoted_at(bytes, at + LISTENER.len());
        let target = target_before(bytes, at);
        if let (Some(event), Some(target)) = (event, target) {
            found.push(Opening {
                at,
                words: format!("the {event} handler on {target}"),
            });
        }
    }

    // `function load(` and `async function load(`.
    for (at, _) in js.match_indices("function ") {
        if at > 0 && is_name_byte(bytes[at - 1]) {
            continue;
        }
        let name_start = at + "function ".len();
        let name_end = name_start
            + bytes[name_start..]
                .iter()
                .take_while(|&&byte| is_name_byte(byte))
                .count();
        if name_end > name_start
            && let Ok(name) = std::str::from_utf8(&bytes[name_start..name_end])
        {
            found.push(Opening {
                at,
                words: format!("function {name}"),
            });
        }
    }

    // `const load = async () => {`, `load = function () {`, `load = async x => {`.
    for (at, _) in js.match_indices('=') {
        let next = bytes.get(at + 1).copied();
        let before = at.checked_sub(1).map(|i| bytes[i]);
        if matches!(next, Some(b'=' | b'>')) || matches!(before, Some(b'=' | b'!' | b'<' | b'>')) {
            continue;
        }
        let mut name_end = at;
        while name_end > 0 && bytes[name_end - 1] == b' ' {
            name_end -= 1;
        }
        let Some((_, name)) = name_before(bytes, name_end) else {
            continue;
        };
        let value = js[at + 1..].trim_start();
        let value = value.strip_prefix("async ").map_or(value, str::trim_start);
        let is_function = value.starts_with("function")
            || is_arrow_with_parameters(value)
            || value
                .split_once("=>")
                .is_some_and(|(head, _)| head.trim().bytes().all(is_name_byte));
        if is_function {
            found.push(Opening {
                at,
                words: format!("function {name}"),
            });
        }
    }

    found.sort_by_key(|opening| opening.at);
    found
}

/// Whether the block that `opening` starts is still open at `at`: its
/// first `{` comes before `at` and is not closed by then.
fn is_open_at(js: &[u8], opening: &Opening, at: usize) -> bool {
    let Some(brace) = js[opening.at..at].iter().position(|&byte| byte == b'{') else {
        return false;
    };
    let mut depth = 0_i64;
    for &byte in &js[opening.at + brace..at] {
        match byte {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return false;
        }
    }
    depth > 0
}

/// Where the code at byte `at` of `js` sits: the innermost handler or named
/// function whose body holds it, in words, or `None` at the top level.
pub fn site_of(js: &str, at: usize) -> Option<String> {
    let bytes = js.as_bytes();
    openings(js)
        .into_iter()
        .filter(|opening| opening.at < at && is_open_at(bytes, opening, at))
        .last()
        .map(|opening| opening.words)
}

/// The places each of `offsets` sits, each named once, in script order.
pub fn sites_of(js: &str, offsets: impl IntoIterator<Item = usize>) -> Vec<String> {
    let mut sites: Vec<String> = Vec::new();
    for at in offsets {
        if let Some(site) = site_of(js, at)
            && !sites.contains(&site)
        {
            sites.push(site);
        }
    }
    sites
}
