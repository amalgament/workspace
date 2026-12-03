//! Which engine runs a workspace AI turn: the in-process `agent_inmem` loop,
//! or opencode in a per-conversation runner reached over ACP.
//!
//! The switch is the multivariate PostHog flag [`AI_RUNTIME_FLAG`]
//! (`inmem` | `opencode`), read for the session's owner and targeted per team
//! in PostHog. Missing, unknown or unreadable reads as [`AiRuntime::Inmem`],
//! so nothing changes for a team until the flag names it.
//!
//! The opencode path never blocks a turn on a runner forever: the claim is
//! tried, retried once, and then the turn runs on `agent_inmem` with a log
//! line ([`RuntimeRoute::Fallback`]). Spike E.1: this is the policy; the
//! runner provider that implements [`RunnerClaim`] is not wired into session
//! open yet.

use std::future::Future;

use feature_flags::{FeatureFlags, FlagSnapshot};
use macro_user_id::user_id::MacroUserIdStr;

#[cfg(test)]
mod test;

/// The PostHog flag that picks a team's runtime.
pub const AI_RUNTIME_FLAG: &str = "ai-runtime";

/// How many times a runner claim is tried before the turn falls back.
pub const RUNNER_CLAIM_ATTEMPTS: u8 = 2;

/// The engine a turn runs on.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    strum::EnumString,
    strum::IntoStaticStr,
    strum::Display,
)]
#[strum(serialize_all = "snake_case")]
pub enum AiRuntime {
    /// The in-process `agent_inmem` loop. The default.
    #[default]
    Inmem,
    /// opencode in the conversation's runner, over ACP.
    Opencode,
}

impl AiRuntime {
    /// The runtime a flag snapshot names; anything but a known variant is
    /// [`Self::Inmem`].
    #[must_use]
    pub fn from_snapshot(flags: &FlagSnapshot) -> Self {
        flags
            .variant(AI_RUNTIME_FLAG)
            .and_then(|variant| variant.parse().ok())
            .unwrap_or_default()
    }

    /// Read the owner's flags. A failed read keeps the default, with a warning.
    pub async fn for_owner<F: FeatureFlags>(flags: &F, owner: &MacroUserIdStr<'_>) -> Self {
        match flags.load(owner).await {
            Ok(snapshot) => Self::from_snapshot(&snapshot),
            Err(error) => {
                tracing::warn!(
                    ?error,
                    "feature flags unavailable; the turn runs on agent_inmem"
                );
                Self::Inmem
            }
        }
    }
}

/// The deployment's own runtime switch, from host settings
/// (`AI_RUNTIME_DEFAULT`, `AI_RUNTIME_OPENCODE_OWNERS`), for deployments that
/// hold no PostHog flag key. It decides first: a listed owner, or every owner
/// when the default is opencode, runs on opencode; anyone else falls through
/// to the flag, which reads as `inmem` when flags are off.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeSetting {
    default: AiRuntime,
    opencode_owners: std::collections::HashSet<String>,
}

/// Why a runtime setting was refused at startup.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RuntimeSettingError {
    /// The default names no runtime.
    #[error("AI_RUNTIME_DEFAULT must be inmem or opencode, not {0:?}")]
    UnknownDefault(String),
    /// An owner entry is not a Macro user id.
    #[error("AI_RUNTIME_OPENCODE_OWNERS entries must be Macro user ids (macro|<email>), not {0:?}")]
    NotAUserId(String),
}

impl RuntimeSetting {
    /// The setting from its two raw values; unset or blank is `inmem` and no
    /// owners. Owner ids compare case-insensitively.
    pub fn parse(default: Option<&str>, owners: Option<&str>) -> Result<Self, RuntimeSettingError> {
        let default = match default.map(str::trim).filter(|v| !v.is_empty()) {
            None => AiRuntime::Inmem,
            Some(value) => value
                .parse()
                .map_err(|_| RuntimeSettingError::UnknownDefault(value.to_owned()))?,
        };
        let mut opencode_owners = std::collections::HashSet::new();
        for owner in owners.unwrap_or_default().split(',').map(str::trim).filter(|v| !v.is_empty()) {
            if MacroUserIdStr::parse_from_str(owner).is_err() {
                return Err(RuntimeSettingError::NotAUserId(owner.to_owned()));
            }
            opencode_owners.insert(owner.to_lowercase());
        }
        Ok(Self { default, opencode_owners })
    }

    /// `Some(Opencode)` when the setting puts `owner` on opencode; `None`
    /// leaves the choice to the flag.
    #[must_use]
    pub fn decides(&self, owner: &str) -> Option<AiRuntime> {
        (self.default == AiRuntime::Opencode || self.opencode_owners.contains(&owner.to_lowercase()))
            .then_some(AiRuntime::Opencode)
    }

    /// Whether the setting puts anyone on opencode.
    #[must_use]
    pub fn names_anyone(&self) -> bool {
        self.default == AiRuntime::Opencode || !self.opencode_owners.is_empty()
    }
}

/// Claiming the conversation's runner: a warm sandbox with opencode behind
/// the ACP sidecar, ready for `session/new`.
pub trait RunnerClaim: Send + Sync {
    /// What a successful claim hands back (the runtime attachment).
    type Runner: Send;
    /// Why a claim failed.
    type Err: std::fmt::Debug + Send;

    /// Claim, or reclaim after a failure, the conversation's runner.
    fn claim(&self) -> impl Future<Output = Result<Self::Runner, Self::Err>> + Send;
}

/// Where one turn runs.
#[derive(Debug)]
pub enum RuntimeRoute<R> {
    /// `agent_inmem`, because the team's runtime is `inmem`.
    Inmem,
    /// opencode in this runner.
    Opencode(R),
    /// `agent_inmem`, because the runner could not be claimed
    /// [`RUNNER_CLAIM_ATTEMPTS`] times.
    Fallback,
}

/// Route one turn: the team's runtime, and for opencode the runner claim with
/// one retry, then `agent_inmem`.
pub async fn route_turn<C: RunnerClaim>(runtime: AiRuntime, runner: &C) -> RuntimeRoute<C::Runner> {
    if runtime == AiRuntime::Inmem {
        return RuntimeRoute::Inmem;
    }
    for attempt in 1..=RUNNER_CLAIM_ATTEMPTS {
        match runner.claim().await {
            Ok(claimed) => return RuntimeRoute::Opencode(claimed),
            Err(error) => tracing::warn!(attempt, ?error, "opencode runner claim failed"),
        }
    }
    tracing::warn!(
        attempts = RUNNER_CLAIM_ATTEMPTS,
        "opencode runner unavailable; this turn runs on agent_inmem"
    );
    RuntimeRoute::Fallback
}
