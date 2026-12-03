//! What a deployment allows every GoHighLevel read: its pace.
//!
//! A location the import reads may run production automations whose tokens
//! share its rate budget, so reads go slowly by default and never faster
//! than a floor. What a read copies (custom fields, notes and tasks) is the
//! person's choice for that import (`import_crm::model::ReadOptions`), never
//! a deployment setting: one organization's choices must not apply to
//! another's. The pace is set by an environment variable (or the
//! `APP_SECRETS_JSON` key of the same name), read once when the host builds
//! its readers.

use std::time::Duration;

#[cfg(test)]
mod test;

/// Milliseconds between requests to one location.
pub const INTERVAL_VAR: &str = "GHL_IMPORT_INTERVAL_MS";

/// The default pace: 2 requests a second, a fifth of HighLevel's 100 per
/// 10 seconds, leaving the rest to the location's other integrations.
pub const DEFAULT_INTERVAL: Duration = Duration::from_millis(500);
/// The fastest pace a setting may ask for: about 8 a second, under
/// HighLevel's 10 a second even before anyone else's traffic.
pub const MIN_INTERVAL: Duration = Duration::from_millis(120);

/// Settings for one deployment's GoHighLevel reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GhlSettings {
    /// Time between requests to one location.
    pub interval: Duration,
}

impl Default for GhlSettings {
    fn default() -> Self {
        Self {
            interval: DEFAULT_INTERVAL,
        }
    }
}

impl GhlSettings {
    /// Settings from `read` (an environment lookup), a missing or unreadable
    /// value keeping the safe default.
    pub fn from_lookup(read: impl Fn(&'static str) -> Option<String>) -> Self {
        let interval = read(INTERVAL_VAR)
            .and_then(|value| match value.trim().parse::<u64>() {
                Ok(millis) => Some(Duration::from_millis(millis)),
                Err(_) => {
                    tracing::warn!(
                        var = INTERVAL_VAR,
                        "not a whole number of milliseconds; using the default"
                    );
                    None
                }
            })
            .map(|interval| interval.max(MIN_INTERVAL))
            .unwrap_or(DEFAULT_INTERVAL);
        Self { interval }
    }
}
