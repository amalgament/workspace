//! Webhook tokens: `mwkh_` then 32 random bytes in URL-safe base64, kept
//! only as a SHA-256.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use sha2::{Digest, Sha256};

#[cfg(test)]
mod test;

/// What every worker webhook token starts with.
pub const TOKEN_PREFIX: &str = "mwkh_";
pub(super) const SECRET_BYTES: usize = 32;
/// Characters of a display id.
pub(super) const DISPLAY_ID_CHARS: usize = 8;
/// What a display id is made of: no look-alike characters.
const DISPLAY_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

/// A fresh token. It is URL-path safe: ASCII letters, digits, `-` and `_`.
pub fn generate() -> String {
    let mut secret = [0_u8; SECRET_BYTES];
    rand::rng().fill_bytes(&mut secret);
    format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(secret))
}

/// The SHA-256 a token is stored and looked up by.
pub fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// A fresh id to tell addresses apart, drawn on its own, so it reveals
/// nothing of the token.
pub fn display_id() -> String {
    let mut rng = rand::rng();
    (0..DISPLAY_ID_CHARS)
        .map(|_| {
            let index = rand::Rng::random_range(&mut rng, 0..DISPLAY_ALPHABET.len());
            char::from(DISPLAY_ALPHABET[index])
        })
        .collect()
}

/// Whether `token` could be one of ours; anything else is not looked up.
pub fn well_formed(token: &str) -> bool {
    token.strip_prefix(TOKEN_PREFIX).is_some_and(|secret| {
        secret.len() == 43
            && secret
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    })
}
