//! Fail-closed scanning of proposed file contents before Git writes.
//!
//! In-process, so the check cannot be skipped by a missing binary on the
//! host. The fixed rules extend `tooling/pii/scan.py`'s `SECRET_PATTERNS`
//! with common provider key formats. Three more rules refuse a URL of any
//! scheme with a password in it, a credential-named assignment whose value
//! looks random, and a credential-named assignment of a short quoted value
//! that reads like a real password. File paths and the version message are
//! scanned as well as content.

use std::sync::LazyLock;

use async_trait::async_trait;
use regex::bytes::Regex;

use crate::domain::models::{CodeProjectError as Error, FileChange};
use crate::domain::ports::SecretScanPort;

#[cfg(test)]
mod test;

/// Known credential shapes. Matching any one refuses the commit.
static KEY_FORMATS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"-----BEGIN [A-Z0-9 ]{0,40}PRIVATE KEY( BLOCK)?-----",
        r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b",
        r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{36}\b",
        r"\bgithub_pat_[A-Za-z0-9_]{20,}\b",
        r"\bglpat-[A-Za-z0-9_-]{20,}\b",
        r"\bxox[baprse]-[A-Za-z0-9-]{10,}\b",
        r"\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{20,}\b",
        r"\bwhsec_[A-Za-z0-9+/=]{24,}\b",
        r"\bsk-ant-[A-Za-z0-9_-]{20,}\b",
        r"\bsk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{32,}\b",
        r"\bAIza[0-9A-Za-z_-]{35}\b",
        r"\bSG\.[A-Za-z0-9_-]{22}\.[A-Za-z0-9_-]{43}\b",
        r"\bnpm_[A-Za-z0-9]{36}\b",
        r"\bhf_[A-Za-z0-9]{34,}\b",
        r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
    ]
    .into_iter()
    .map(|pattern| Regex::new(pattern).expect("secret pattern compiles"))
    .collect()
});

/// `api_key = "..."`, `"clientSecret": "..."`, `TOKEN: ...` and similar. The
/// value is judged separately so names alone never refuse a commit.
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(?:secret|token|passw(?:or)?d|pwd|api[_-]?key|apikey|access[_-]?key|private[_-]?key|client[_-]?secret|auth[_-]?key|credential)[A-Za-z0-9_-]*["']?\s*[:=]\s*["'`]?([A-Za-z0-9+/=_-]{20,})"#,
    )
    .expect("assignment pattern compiles")
});

/// `scheme://user:password@host` for any scheme (`postgres`, `redis`,
/// `mongodb+srv`, `amqp`, `https`, ...). The user may be empty, as in
/// `redis://:password@host`.
static URL_CREDENTIALS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b[a-z][a-z0-9+.-]{1,30}://([^\s:/@]*):([^\s/@]{6,})@[^\s/@]+")
        .expect("url pattern compiles")
});

/// A credential-named key, ending in the credential word, assigned a quoted
/// value of eight or more characters: `db_password = "..."`,
/// `"secret": '...'`. The value is judged by [`looks_like_password`].
static QUOTED_ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(?:secret|token|passw(?:or)?d|passphrase|pwd|api[_-]?key|access[_-]?key|private[_-]?key|auth[_-]?key|credentials?)["']?\s*[:=]\s*(?:"([^"\r\n]{8,})"|'([^'\r\n]{8,})'|`([^`\r\n]{8,})`)"#,
    )
    .expect("quoted assignment pattern compiles")
});

/// Words, dotted names, selectors and paths: `password_confirmation_input`,
/// `settings.secret_key`, `auth/token`.
static IDENTIFIER_LIKE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z]+(?:[_.:/-]+[A-Za-z]+)*$").expect("identifier pattern compiles")
});

/// Fragments that mark a value as a stand-in, not a credential.
const PLACEHOLDER_FRAGMENTS: &[&[u8]] = &[
    b"changeme",
    b"change_me",
    b"change-me",
    b"placeholder",
    b"example",
    b"your",
    b"dummy",
    b"redacted",
    b"replace",
    b"xxx",
    b"***",
    b"...",
    b"${",
    b"{{",
    b"<",
    b">",
    b"%(",
    b"%s",
];

/// Whole values that are stand-ins.
const PLACEHOLDER_VALUES: &[&[u8]] = &[b"password", b"passwd", b"secret", b"username:password"];

/// An obvious stand-in: `changeme`, `<password>`, `${DB_PASSWORD}`, `$TOKEN`,
/// `xxxxxxxx`, `your-password-here`.
fn is_placeholder(value: &[u8]) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.starts_with(b"$")
        || PLACEHOLDER_VALUES.contains(&lower.as_slice())
        || PLACEHOLDER_FRAGMENTS.iter().any(|fragment| {
            lower
                .windows(fragment.len())
                .any(|window| window == *fragment)
        })
}

/// A short quoted value that reads like a real password: no spaces, not a
/// stand-in, not a plain word or dotted name, not a URL or path, and more
/// than a few distinct characters. A lone dictionary word is let through to
/// keep ordinary labels and field names writable.
fn looks_like_password(value: &[u8]) -> bool {
    let mut distinct = [false; 256];
    for byte in value {
        distinct[usize::from(*byte)] = true;
    }
    !value.iter().any(u8::is_ascii_whitespace)
        && !is_placeholder(value)
        && !IDENTIFIER_LIKE.is_match(value)
        && !value.windows(3).any(|window| window == b"://")
        && !value.starts_with(b"/")
        && !value.starts_with(b"./")
        && distinct.iter().filter(|seen| **seen).count() >= 5
}

/// Shannon entropy in bits per byte.
fn entropy(value: &[u8]) -> f64 {
    let mut counts = [0u32; 256];
    for byte in value {
        counts[*byte as usize] += 1;
    }
    let length = value.len() as f64;
    counts
        .iter()
        .filter(|count| **count > 0)
        .map(|count| {
            let p = f64::from(*count) / length;
            -p * p.log2()
        })
        .sum()
}

/// A value that reads like generated key material rather than a word, an
/// identifier or a placeholder.
fn looks_random(value: &[u8]) -> bool {
    let has_digit = value.iter().any(u8::is_ascii_digit);
    let has_letter = value.iter().any(u8::is_ascii_alphabetic);
    has_digit && has_letter && entropy(value) >= 3.5
}

/// True when `content` holds something that looks like a credential.
pub fn contains_secret(content: &[u8]) -> bool {
    if KEY_FORMATS.iter().any(|pattern| pattern.is_match(content)) {
        return true;
    }
    let url = URL_CREDENTIALS.captures_iter(content).any(|captures| {
        let user = captures.get(1).map_or(&b""[..], |found| found.as_bytes());
        captures.get(2).is_some_and(|password| {
            // `postgres://postgres:postgres@localhost` is a local default.
            !is_placeholder(password.as_bytes()) && password.as_bytes() != user
        })
    });
    url || ASSIGNMENT
        .captures_iter(content)
        .filter_map(|captures| captures.get(1))
        .any(|value| looks_random(value.as_bytes()))
        || QUOTED_ASSIGNMENT.captures_iter(content).any(|captures| {
            captures
                .iter()
                .skip(1)
                .flatten()
                .any(|value| looks_like_password(value.as_bytes()))
        })
}

/// Refuses any commit whose paths, message or new content hold a credential.
pub struct PatternSecretScanner;

#[async_trait]
impl SecretScanPort for PatternSecretScanner {
    async fn scan(&self, changes: &[FileChange], message: &str) -> Result<(), Error> {
        let found = contains_secret(message.as_bytes())
            || changes.iter().any(|change| {
                contains_secret(change.path.as_bytes())
                    || change.content.as_deref().is_some_and(contains_secret)
            });
        if found {
            // The path and value stay out of logs and the reply: the
            // matched bytes are the credential.
            tracing::warn!("code project write refused: it looks like it holds a credential");
            return Err(Error::Invalid(
                "a file, path or message looks like it holds a credential; remove it and use a connection or secret setting instead",
            ));
        }
        Ok(())
    }
}
