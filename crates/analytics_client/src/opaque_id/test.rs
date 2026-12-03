use super::*;

#[test]
fn matches_the_web_apps_derivation() {
    // printf 'amalgament-posthog-v1\0macro|user-1@example.com' | shasum -a 256
    assert_eq!(
        opaque_distinct_id("macro|user-1@example.com"),
        "u_c6e7676e4ce0ff72eac453cba6165e8e"
    );
}

#[test]
fn never_contains_the_account_id() {
    let id = opaque_distinct_id("macro|someone@example.com");
    assert!(!id.contains("someone"));
    assert!(!id.contains('@'));
    assert_eq!(id.len(), 34);
}
