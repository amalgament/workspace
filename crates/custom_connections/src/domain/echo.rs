//! Whether an API's answer carries the login the call was sent with.
//!
//! Hiding an echoed login inside an answer can never be complete: an API can
//! write it in more forms than any list of replacements covers. So a call
//! whose answer carries the login in any form found here is refused whole,
//! with a fixed message, and nothing of the answer is returned
//! ([`super::models::FetchError::LoginEchoed`]).
//!
//! What is looked for, for each login value:
//! - the value itself, its hex, and its base64 and base64url at each of the
//!   three byte alignments, so it is found inside a longer encoded blob;
//! - its pieces: every run of a third of it (at least [`MIN_PIECE`] bytes),
//!   raw and encoded the same ways, so a value split across fields or lines
//!   is found from any piece;
//!
//! in each of these readings of the answer (its content type and its body),
//! and of the readings derived from them, up to [`MAX_DEPTH`] steps deep:
//! - percent-decoded (also partial encoding, and twice-encoded at depth 2);
//! - JSON-like text scanned in the order written (whole, NDJSON, or cut
//!   off) as every key and string, unescaped, one per line, and its values
//!   run together without the keys, so a value split across fields reads
//!   whole;
//! - backslash escapes undone, for JSON-like text that does not parse;
//! - every space removed (ASCII, and on text any Unicode space or
//!   zero-width character), so a wrapped or spaced-out value reads whole;
//! - every base64 or base64url run decoded.
//!
//! Every comparison ignores ASCII letter case. That only finds more, never
//! less, so it is always safe for a refusal. An answer too large to read in
//! all these ways within the budget is refused too: the check fails closed.

#[cfg(test)]
mod test;

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use zeroize::Zeroizing;

/// The shortest login value a new connection may be saved with, for the
/// kinds whose values are credentials of their own (a token, a header
/// value, a client secret, a signing secret). A shorter one would match
/// ordinary text; one saved before this rule still refuses on any match.
pub const MIN_LOGIN_BYTES: usize = 8;

/// A password shorter than this is a placeholder (`x`, with an API key sent
/// as the username): the username is then the credential.
pub const PLACEHOLDER_PASSWORD_BELOW: usize = 4;

/// Whether `username` reads as an API key sent as the username: long enough
/// to be a credential, with no `@` or space (an email or a name).
#[must_use]
pub fn is_key_username(username: &str) -> bool {
    username.len() >= MIN_LOGIN_BYTES
        && !username.contains('@')
        && !username.chars().any(char::is_whitespace)
}

/// The shortest piece of a value looked for on its own.
pub const MIN_PIECE: usize = 8;

/// The shortest encoded form looked for; shorter ones match ordinary text.
const MIN_ENCODED: usize = 8;

/// The shortest run read as base64.
const MIN_BASE64_RUN: usize = 12;

/// How many steps of decoding are followed from the answer: enough for a
/// value encoded twice (percent-encoded twice, or JSON inside base64).
pub const MAX_DEPTH: usize = 2;

/// The most readings of one answer.
const MAX_READINGS: usize = 256;

/// The most bytes across all readings of one answer. Past it the answer is
/// refused rather than read in part.
const MAX_READ_BYTES: usize = 64 * 1024 * 1024;

/// The login values of one call, as a matcher over every form of each.
pub struct LoginWatch {
    matcher: Option<AhoCorasick>,
    /// Every byte that occurs in a form looked for, in both letter cases.
    /// A reading with every other byte dropped joins a value split by any
    /// separator: a Unicode format character, an invalid UTF-8 byte, a
    /// control character, punctuation.
    keep: [bool; 256],
}

/// `reading` with every byte not in `keep` dropped.
fn kept_only(reading: &[u8], keep: &[bool; 256]) -> Vec<u8> {
    reading
        .iter()
        .copied()
        .filter(|byte| keep[usize::from(*byte)])
        .collect()
}

/// Every form of `value` that is looked for.
fn forms_of(value: &[u8], out: &mut Vec<Zeroizing<Vec<u8>>>) {
    if value.is_empty() {
        return;
    }
    out.push(Zeroizing::new(value.to_vec()));
    let spaceless: Vec<u8> = value
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if spaceless.len() != value.len() && !spaceless.is_empty() {
        out.push(Zeroizing::new(spaceless));
    }
    let hex = hex::encode(value).into_bytes();
    if hex.len() >= MIN_ENCODED {
        out.push(Zeroizing::new(hex));
    }
    for engine in [&STANDARD_NO_PAD, &URL_SAFE_NO_PAD] {
        for offset in 0..3usize {
            let mut padded = Zeroizing::new(vec![0u8; offset]);
            padded.extend_from_slice(value);
            let encoded = Zeroizing::new(engine.encode(padded.as_slice()).into_bytes());
            // Characters that depend on a byte before the value, and the
            // last partial group, which depends on the byte after it.
            let skip = match offset {
                0 => 0,
                1 => 2,
                _ => 3,
            };
            let whole = (offset + value.len()) / 3 * 4;
            if let Some(form) = encoded.get(skip..whole)
                && form.len() >= MIN_ENCODED
            {
                out.push(Zeroizing::new(form.to_vec()));
            }
        }
    }
}

impl LoginWatch {
    /// A watch for `values`: every form of each value, and of each of its
    /// pieces. An empty value is skipped; every other value is looked for,
    /// however short.
    #[must_use]
    pub fn new(values: &[Zeroizing<String>]) -> Self {
        Self::with_whole(values, &[])
    }

    /// A watch for `values` and their pieces, and for `whole` only as each
    /// whole value: one that holds a part people see, such as
    /// `user:password`, whose pieces would include the username.
    #[must_use]
    pub fn with_whole(values: &[Zeroizing<String>], whole: &[Zeroizing<String>]) -> Self {
        let mut needles: Vec<Zeroizing<Vec<u8>>> = Vec::new();
        for value in values {
            let bytes = value.as_bytes();
            forms_of(bytes, &mut needles);
            let piece = MIN_PIECE.max(bytes.len().div_ceil(3));
            if bytes.len() > piece {
                for window in bytes.windows(piece) {
                    forms_of(window, &mut needles);
                }
            }
        }
        for value in whole {
            forms_of(value.as_bytes(), &mut needles);
        }
        needles.sort_by(|a, b| a.as_slice().cmp(b.as_slice()));
        needles.dedup_by(|a, b| a.as_slice() == b.as_slice());
        let mut keep = [false; 256];
        for byte in needles.iter().flat_map(|needle| needle.iter().copied()) {
            keep[usize::from(byte.to_ascii_lowercase())] = true;
            keep[usize::from(byte.to_ascii_uppercase())] = true;
        }
        let matcher = (!needles.is_empty())
            .then(|| {
                AhoCorasickBuilder::new()
                    .ascii_case_insensitive(true)
                    .match_kind(MatchKind::LeftmostFirst)
                    .build(needles.iter().map(|needle| needle.as_slice()))
                    .ok()
            })
            .flatten();
        Self { matcher, keep }
    }

    /// Whether this watch looks for anything.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.matcher.is_none()
    }

    /// Whether the answer (its content type and body) carries a login value
    /// in any form read here, or is too large to read in full.
    #[must_use]
    pub fn found_in(&self, content_type: Option<&str>, body: &[u8]) -> bool {
        let Some(matcher) = &self.matcher else {
            return false;
        };
        let mut level: Vec<Vec<u8>> = vec![body.to_vec()];
        if let Some(content_type) = content_type {
            level.push(content_type.as_bytes().to_vec());
        }
        let mut readings = level.len();
        let mut read_bytes: usize = level.iter().map(Vec::len).sum();
        let mut seen: std::collections::HashSet<u64> = level.iter().map(|r| digest(r)).collect();
        // Each reading is also read with every byte that occurs in no
        // watched form dropped, so no separator can split a value.
        let hit = |reading: &[u8]| {
            matcher.is_match(reading) || {
                let kept = kept_only(reading, &self.keep);
                kept.len() != reading.len() && matcher.is_match(kept.as_slice())
            }
        };
        for depth in 0..=MAX_DEPTH {
            if level.iter().any(|reading| hit(reading.as_slice())) {
                return true;
            }
            if depth == MAX_DEPTH {
                break;
            }
            let mut next = Vec::new();
            for reading in &level {
                for derived in derive(reading) {
                    if !seen.insert(digest(&derived)) {
                        continue;
                    }
                    readings += 1;
                    read_bytes = read_bytes.saturating_add(derived.len());
                    if readings > MAX_READINGS || read_bytes > MAX_READ_BYTES {
                        // Too much to read in full: refuse rather than
                        // pass an answer read only in part.
                        return true;
                    }
                    next.push(derived);
                }
            }
            if next.is_empty() {
                break;
            }
            level = next;
        }
        false
    }
}

/// A reading's fingerprint, so one reached two ways is read once.
fn digest(reading: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    reading.hash(&mut hasher);
    hasher.finish()
}

/// The readings derived from `reading` in one step. A step that changes
/// nothing gives nothing.
fn derive(reading: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    if let Some(decoded) = percent_decoded(reading) {
        out.push(decoded);
    }
    let (lines, joined) = json_strings(reading);
    if let Some(lines) = lines {
        out.push(lines);
    }
    if let Some(joined) = joined {
        out.push(joined);
    }
    if let Some(unescaped) = unescaped(reading) {
        out.push(unescaped);
    }
    if reading.iter().any(u8::is_ascii_whitespace) {
        let spaceless: Vec<u8> = reading
            .iter()
            .copied()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        out.push(spaceless);
    }
    if let Some(spaceless) = unicode_spaceless(reading) {
        out.push(spaceless);
    }
    if let Some(decoded) = base64_runs(reading) {
        out.push(decoded);
    }
    out.retain(|derived| derived.as_slice() != reading);
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Every `%XX` decoded and every `+` read as a space; anything else kept.
fn percent_decoded(reading: &[u8]) -> Option<Vec<u8>> {
    if !reading.contains(&b'%') && !reading.contains(&b'+') {
        return None;
    }
    let mut out = Vec::with_capacity(reading.len());
    let mut i = 0;
    while let Some(&byte) = reading.get(i) {
        if byte == b'%'
            && let (Some(high), Some(low)) = (
                reading.get(i + 1).copied().and_then(hex_value),
                reading.get(i + 2).copied().and_then(hex_value),
            )
        {
            out.push(high << 4 | low);
            i += 3;
            continue;
        }
        out.push(if byte == b'+' { b' ' } else { byte });
        i += 1;
    }
    Some(out)
}

/// A byte of a bare JSON word: a number, or `true`, `false`, `null`.
fn is_bare(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'+' | b'.' | b'_')
}

/// Every string of the reading taken as JSON-like text, in the order
/// written: each quoted string unescaped, one per line; and the values alone
/// (strings that are not keys, and bare words other than `true`, `false`
/// and `null`) run together. Read by scanning, not parsing, so no field
/// order is changed (a parsed object sorts its keys) and text that does not
/// parse, NDJSON or a cut-off body, is read too.
fn json_strings(reading: &[u8]) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let mut all: Vec<Vec<u8>> = Vec::new();
    let mut values: Vec<u8> = Vec::new();
    let mut quoted = false;
    let mut i = 0;
    while let Some(&byte) = reading.get(i) {
        if byte == b'"' {
            let mut j = i + 1;
            let mut closed = None;
            while let Some(&inner) = reading.get(j) {
                match inner {
                    b'\\' => j += 2,
                    b'"' => {
                        closed = Some(j);
                        break;
                    }
                    _ => j += 1,
                }
            }
            let Some(end) = closed else {
                // A string the body cuts off: the rest of the body is its
                // value, unescaped as far as it goes.
                let rest = reading.get(i + 1..).unwrap_or_default();
                let text = unescaped(rest).unwrap_or_else(|| rest.to_vec());
                values.extend_from_slice(&text);
                all.push(text);
                quoted = true;
                break;
            };
            let literal = reading.get(i..=end).unwrap_or_default();
            let text = serde_json::from_slice::<String>(literal)
                .map(String::into_bytes)
                .unwrap_or_else(|_| reading.get(i + 1..end).unwrap_or_default().to_vec());
            let mut next = end + 1;
            while reading.get(next).is_some_and(u8::is_ascii_whitespace) {
                next += 1;
            }
            if reading.get(next) != Some(&b':') {
                values.extend_from_slice(&text);
            }
            all.push(text);
            quoted = true;
            i = end + 1;
            continue;
        }
        if is_bare(byte) {
            let from = i;
            while reading.get(i).copied().is_some_and(is_bare) {
                i += 1;
            }
            let word = reading.get(from..i).unwrap_or_default();
            if !matches!(word, b"true" | b"false" | b"null") {
                values.extend_from_slice(word);
                all.push(word.to_vec());
            }
            continue;
        }
        i += 1;
    }
    if !quoted {
        return (None, None);
    }
    let lines = all.join(&b'\n');
    (Some(lines), (!values.is_empty()).then_some(values))
}

/// Characters that show nothing and may sit inside a value: Unicode's
/// default-ignorable code points (DerivedCoreProperties), plus the
/// replacement character a lossy read writes for an invalid byte. Spaces
/// and control characters are caught by `char::is_whitespace` and
/// `char::is_control`.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFF8}'
            | '\u{FFFD}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// The reading as text with every Unicode space and invisible character
/// removed, when it holds any byte beyond ASCII.
fn unicode_spaceless(reading: &[u8]) -> Option<Vec<u8>> {
    if reading.is_ascii() {
        return None;
    }
    let text = String::from_utf8_lossy(reading);
    let kept: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control() && !is_invisible(*c))
        .collect();
    Some(kept.into_bytes())
}

/// Backslash escapes undone (`\uXXXX`, `\xXX`, `\/`, `\\`, `\"` and the
/// letter escapes), for text that is not JSON but escapes like it.
fn unescaped(reading: &[u8]) -> Option<Vec<u8>> {
    if !reading.contains(&b'\\') {
        return None;
    }
    let mut out = Vec::with_capacity(reading.len());
    let mut i = 0;
    while let Some(&byte) = reading.get(i) {
        let next = match reading.get(i + 1) {
            Some(&next) if byte == b'\\' => next,
            _ => {
                out.push(byte);
                i += 1;
                continue;
            }
        };
        let hex_run = |start: usize, len: usize| -> Option<u32> {
            let digits = reading.get(start..start + len)?;
            digits
                .iter()
                .try_fold(0u32, |acc, b| Some(acc << 4 | u32::from(hex_value(*b)?)))
        };
        match next {
            b'u' => {
                if let Some(code) = hex_run(i + 2, 4) {
                    let mut buf = [0u8; 4];
                    let text = char::from_u32(code)
                        .unwrap_or('\u{fffd}')
                        .encode_utf8(&mut buf);
                    out.extend_from_slice(text.as_bytes());
                    i += 6;
                    continue;
                }
            }
            b'x' => {
                if let Some(code) = hex_run(i + 2, 2) {
                    out.push(u8::try_from(code).unwrap_or(b'?'));
                    i += 4;
                    continue;
                }
            }
            b'n' => {
                out.push(b'\n');
                i += 2;
                continue;
            }
            b't' => {
                out.push(b'\t');
                i += 2;
                continue;
            }
            b'r' => {
                out.push(b'\r');
                i += 2;
                continue;
            }
            b'/' | b'\\' | b'"' | b'\'' => {
                out.push(next);
                i += 2;
                continue;
            }
            _ => {}
        }
        out.push(byte);
        i += 1;
    }
    Some(out)
}

fn is_base64_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'-' | b'_' | b'=')
}

/// Every base64 or base64url run of at least [`MIN_BASE64_RUN`] characters,
/// decoded (padding or not), one per line.
fn base64_runs(reading: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for run in reading.split(|b| !is_base64_byte(*b)) {
        let run: Vec<u8> = run.iter().copied().filter(|b| *b != b'=').collect();
        if run.len() < MIN_BASE64_RUN {
            continue;
        }
        let url = run.iter().any(|b| matches!(b, b'-' | b'_'));
        let engine = if url {
            &URL_SAFE_NO_PAD
        } else {
            &STANDARD_NO_PAD
        };
        // A run whose length is not a whole number of groups decodes from
        // its start once the stray last characters are dropped.
        let usable = run.len() - usize::from(run.len() % 4 == 1);
        if let Some(whole) = run.get(..usable)
            && let Ok(decoded) = engine.decode(whole)
        {
            out.extend_from_slice(&decoded);
            out.push(b'\n');
        }
    }
    (!out.is_empty()).then_some(out)
}
