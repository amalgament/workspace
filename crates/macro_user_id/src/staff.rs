//! The staff email domain.
//!
//! Which accounts are staff is deployment configuration, not a constant:
//! the one staff domain is read once from the `STAFF_EMAIL_DOMAIN`
//! environment variable. Unset or empty means no account is staff.

use std::sync::LazyLock;

/// Environment variable naming the one email domain whose accounts are staff.
///
/// Unset, empty or whitespace: no account is staff.
pub const STAFF_EMAIL_DOMAIN_ENV: &str = "STAFF_EMAIL_DOMAIN";

static FROM_ENV: LazyLock<Option<String>> = LazyLock::new(|| {
    #[expect(
        clippy::disallowed_methods,
        reason = "this crate stays wasm-safe (a hakari traversal exclude), so it cannot \
                  depend on macro_env_var; the deployment sets STAFF_EMAIL_DOMAIN in each \
                  container's process environment"
    )]
    let raw = std::env::var(STAFF_EMAIL_DOMAIN_ENV).ok();
    normalize(raw.as_deref())
});

#[cfg(any(test, feature = "test-utils"))]
static TEST_OVERRIDE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The configured staff email domain, lowercased, or `None` when no account
/// is staff.
pub fn staff_email_domain() -> Option<&'static str> {
    #[cfg(any(test, feature = "test-utils"))]
    if let Some(domain) = TEST_OVERRIDE.get() {
        return Some(domain.as_str());
    }
    FROM_ENV.as_deref()
}

/// Whether this process has a staff email domain at all.
///
/// Staff-only routes are left unmounted when this is false.
pub fn staff_domain_configured() -> bool {
    staff_email_domain().is_some()
}

/// Sets the staff email domain for the rest of this process. Exists only in
/// test builds (this crate's tests, or the `test-utils` feature that other
/// crates turn on in their dev-dependencies): a test that needs a staff
/// account calls this first, because the default matches nobody.
///
/// # Panics
///
/// Panics when `domain` is empty, or when a different domain was already set.
#[cfg(any(test, feature = "test-utils"))]
pub fn set_staff_email_domain_for_tests(domain: &str) {
    let wanted = normalize(Some(domain)).expect("a test staff domain must not be empty");
    let set = TEST_OVERRIDE.get_or_init(|| wanted.clone());
    assert_eq!(
        set, &wanted,
        "a different staff domain was already set in this process"
    );
}

/// Reads a raw setting: trimmed and lowercased, `None` when unset or empty.
pub(crate) fn normalize(raw: Option<&str>) -> Option<String> {
    let domain = raw?.trim();
    (!domain.is_empty()).then(|| domain.to_ascii_lowercase())
}

/// Whether `domain` is exactly the configured staff domain. Never a suffix
/// or substring match, and never true when nothing is configured.
pub(crate) fn domain_is_staff(domain: &str, configured: Option<&str>) -> bool {
    configured.is_some_and(|staff| domain.eq_ignore_ascii_case(staff))
}

#[cfg(test)]
mod tests;
