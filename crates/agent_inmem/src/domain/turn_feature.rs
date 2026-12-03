//! A per-turn feature (skill routing, the workspace map) decided by a plain
//! deployment setting first and the owner's PostHog flag second.
//!
//! A deployment with no flag provider (the harness on prod has no PostHog
//! key, by design) would otherwise read every flag as unavailable and turn
//! the feature off for everyone. Here the setting decides when there is no
//! flag source: `on` (unset is on) runs the feature; `off` never does. Where
//! flags can be read, the owner's flag decides, so it can still turn the
//! feature off; a flag read that fails keeps the setting's `on`.

use feature_flags::FeatureFlags;
use macro_user_id::user_id::MacroUserIdStr;

#[cfg(test)]
mod test;

/// A deployment's setting for one per-turn feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureSetting {
    /// The feature runs, unless the owner's flag says otherwise.
    On,
    /// The feature never runs.
    Off,
}

impl FeatureSetting {
    /// `on` or `off`, case-insensitively; unset or blank is `On`.
    ///
    /// # Errors
    ///
    /// Any other value, named in the error.
    pub fn parse(value: Option<&str>) -> Result<Self, String> {
        match value.map(str::trim).filter(|value| !value.is_empty()) {
            None => Ok(Self::On),
            Some(value) if value.eq_ignore_ascii_case("on") => Ok(Self::On),
            Some(value) if value.eq_ignore_ascii_case("off") => Ok(Self::Off),
            Some(value) => Err(format!("must be on or off, got {value:?}")),
        }
    }

    /// The setting's name, for the startup log.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

/// One per-turn feature: the setting, and the flag source when there is one.
pub struct TurnFeature<F> {
    setting: FeatureSetting,
    flags: Option<F>,
    key: &'static str,
}

impl<F: FeatureFlags> TurnFeature<F> {
    /// The feature named `key` in PostHog, under `setting`, read from
    /// `flags` when the deployment has a flag provider.
    pub fn new(setting: FeatureSetting, flags: Option<F>, key: &'static str) -> Self {
        Self {
            setting,
            flags,
            key,
        }
    }

    /// Whether `owner`'s turn runs the feature.
    pub async fn enabled(&self, owner: &MacroUserIdStr<'_>) -> bool {
        if self.setting == FeatureSetting::Off {
            return false;
        }
        let Some(flags) = &self.flags else {
            return true;
        };
        match flags.load(owner).await {
            Ok(snapshot) => snapshot.is_enabled(self.key),
            Err(error) => {
                tracing::warn!(
                    ?error,
                    flag = self.key,
                    "feature flags unavailable; the setting's on stands"
                );
                true
            }
        }
    }
}
