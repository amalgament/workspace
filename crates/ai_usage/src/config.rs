//! Startup configuration for prospective AI quota enforcement.

use rootcause::prelude::ResultExt as _;

use crate::domain::counting::AiUsageEnforcement;

#[cfg(test)]
mod test;

/// The value of `ENABLE_AI_USAGE_ENFORCEMENT` that counts every feature.
const EVERY_FEATURE: &str = "every_feature";

/// Fail closed at provider boundaries in the Amalgament deployment mode.
/// Startup configuration validation reports malformed values separately.
pub fn requires_prepaid_financial_scope() -> bool {
    match std::env::var("ENABLE_AI_USAGE_ENFORCEMENT") {
        Ok(value) => prepaid_required_value(Some(&value)),
        Err(std::env::VarError::NotUnicode(_)) => true,
        Err(std::env::VarError::NotPresent) => false,
    }
}

fn prepaid_required_value(value: Option<&str>) -> bool {
    match value {
        Some(EVERY_FEATURE) => true,
        Some("true" | "false") | None => false,
        Some(_) => true,
    }
}

// Keep configuration deserialization outside the domain policy. MacroConfig
// hands over the raw Doppler/environment value as a JSON boolean or, for
// `every_feature`, a string; nothing else is accepted.
impl<'de> serde::Deserialize<'de> for AiUsageEnforcement {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Policy;
        impl serde::de::Visitor<'_> for Policy {
            type Value = AiUsageEnforcement;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                write!(f, "true, false or \"{EVERY_FEATURE}\"")
            }

            fn visit_bool<E: serde::de::Error>(self, enabled: bool) -> Result<Self::Value, E> {
                Ok(if enabled {
                    AiUsageEnforcement::Enabled
                } else {
                    AiUsageEnforcement::Disabled
                })
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                if value == EVERY_FEATURE {
                    Ok(AiUsageEnforcement::EveryFeature)
                } else {
                    Err(E::invalid_value(serde::de::Unexpected::Str(value), &self))
                }
            }
        }
        deserializer.deserialize_any(Policy)
    }
}

/// Load `ENABLE_AI_USAGE_ENFORCEMENT` once at service startup.
///
/// Missing means disabled. Only `true`, `false` and `every_feature` are
/// accepted when present; malformed or non-Unicode values return an error that
/// the host must propagate to fail startup. This does not enable financial
/// settlement; that is the separately loaded `ENABLE_AI_USAGE_BILLING` policy.
pub fn load_ai_usage_enforcement() -> Result<AiUsageEnforcement, rootcause::Report> {
    const NAME: &str = "ENABLE_AI_USAGE_ENFORCEMENT";
    let value =
        macro_env_var::optional_read_env_var(NAME).context(format!("failed to read {NAME}"))?;
    parse_enforcement(value.as_deref())
}

fn parse_enforcement(value: Option<&str>) -> Result<AiUsageEnforcement, rootcause::Report> {
    if value == Some(EVERY_FEATURE) {
        return Ok(AiUsageEnforcement::EveryFeature);
    }
    if parse_startup_flag("ENABLE_AI_USAGE_ENFORCEMENT", value)? {
        Ok(AiUsageEnforcement::Enabled)
    } else {
        Ok(AiUsageEnforcement::Disabled)
    }
}

/// Load a default-off `true`/`false` policy flag once at service startup.
///
/// Missing means `false`. Only raw `true` and `false` are accepted when present;
/// malformed or non-Unicode values return an error that the host must propagate
/// to fail startup.
///
/// Hosts using MacroConfig must call this loader as well: its defaulted fields
/// treat `null` as absent, but a present non-boolean flag must fail startup. The
/// returned value is authoritative (including process-env fallback when the
/// Doppler application configuration omits the key).
pub fn load_startup_flag(name: &'static str) -> Result<bool, rootcause::Report> {
    // Unlike maybe_env_var!, this preserves errors for present non-Unicode values.
    let value =
        macro_env_var::optional_read_env_var(name).context(format!("failed to read {name}"))?;
    parse_startup_flag(name, value.as_deref())
}

fn parse_startup_flag(name: &str, value: Option<&str>) -> Result<bool, rootcause::Report> {
    Ok(value
        .map(str::parse::<bool>)
        .transpose()
        .context(format!("{name} must be true or false"))?
        .unwrap_or(false))
}
