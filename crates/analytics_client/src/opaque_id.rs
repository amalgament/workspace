//! The pseudonymous PostHog identity the web app uses, derived the same way on
//! the server so server events join the browser's person.

#[cfg(test)]
mod test;

use sha2::{Digest, Sha256};

/// Must match `OPAQUE_ID_SALT` in `apps/web/src/lib/analytics/posthog-privacy.ts`.
const OPAQUE_ID_SALT: &str = "amalgament-posthog-v1";

/// The PostHog `distinct_id` for an account: `u_` and the first 32 hex digits
/// of SHA-256 over the salt, a NUL byte and the account id
/// (`macro|<lowercase email>`). The account id embeds the email, so it never
/// leaves the server; this id does.
pub fn opaque_distinct_id(account_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(OPAQUE_ID_SALT.as_bytes());
    hasher.update([0u8]);
    hasher.update(account_id.as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("u_{}", &digest[..32])
}
