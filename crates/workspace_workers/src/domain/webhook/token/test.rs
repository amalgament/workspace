use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use super::*;

#[test]
fn a_token_is_the_prefix_then_32_random_bytes() {
    let token = generate();
    assert!(token.starts_with(TOKEN_PREFIX));
    let secret = URL_SAFE_NO_PAD
        .decode(&token[TOKEN_PREFIX.len()..])
        .unwrap();
    assert_eq!(secret.len(), SECRET_BYTES);
    assert!(well_formed(&token));
    assert_ne!(generate(), token);
}

#[test]
fn other_shapes_are_not_tokens() {
    assert!(!well_formed("mdbw_abc"));
    assert!(!well_formed("mwkh_short"));
    assert!(!well_formed(&format!("mwkh_{}", "a/".repeat(22))));
}

#[test]
fn a_display_id_is_drawn_apart_from_any_token() {
    let id = display_id();
    assert_eq!(id.len(), DISPLAY_ID_CHARS);
    assert!(id.bytes().all(|byte| DISPLAY_ALPHABET.contains(&byte)));
    assert_ne!(display_id(), id);
}
