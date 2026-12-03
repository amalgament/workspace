//! Whether a turn carries the workspace map (`ai_tools::workspace_map`): the
//! databases, connected apps and code projects the owner can reach, with
//! their ids, in the turn's part of the prompt. The deployment's
//! `AI_WORKSPACE_MAP` setting (unset on) decides, and where flags can be
//! read the owner's [`WORKSPACE_MAP`] flag can turn it off.

use std::{future::Future, pin::Pin};

use feature_flags::FeatureFlags;
use macro_user_id::user_id::MacroUserIdStr;

#[cfg(test)]
mod test;

/// PostHog key evaluated for the session owner.
pub const WORKSPACE_MAP: &str = "workspace-map";

/// Whether a turn carries the workspace map.
pub trait WorkspaceMapPolicy: Send + Sync {
    /// Whether `owner`'s turns carry it; unavailable flags do not.
    fn maps<'a>(
        &'a self,
        owner: &'a MacroUserIdStr<'_>,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;
}

/// Default when this deployment has no feature-flag provider.
pub struct NoWorkspaceMap;

impl WorkspaceMapPolicy for NoWorkspaceMap {
    fn maps<'a>(
        &'a self,
        _: &'a MacroUserIdStr<'_>,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async { false })
    }
}

/// Maps the workspace under the deployment's setting (`AI_WORKSPACE_MAP`,
/// unset on), with [`WORKSPACE_MAP`] deciding where flags can be read; see
/// [`crate::domain::turn_feature`].
pub struct SettingWorkspaceMap<F>(crate::domain::turn_feature::TurnFeature<F>);

impl<F: FeatureFlags> SettingWorkspaceMap<F> {
    /// Map under `setting`, asking `flags` when there is a provider.
    pub fn new(setting: crate::domain::turn_feature::FeatureSetting, flags: Option<F>) -> Self {
        Self(crate::domain::turn_feature::TurnFeature::new(
            setting,
            flags,
            WORKSPACE_MAP,
        ))
    }
}

impl<F: FeatureFlags> WorkspaceMapPolicy for SettingWorkspaceMap<F> {
    fn maps<'a>(
        &'a self,
        owner: &'a MacroUserIdStr<'_>,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(self.0.enabled(owner))
    }
}

/// Maps the workspace for owners with [`WORKSPACE_MAP`].
pub struct FlaggedWorkspaceMap<F> {
    flags: F,
}

impl<F: FeatureFlags> FlaggedWorkspaceMap<F> {
    /// Compose with a provider whose load has a bounded deadline.
    pub fn new(flags: F) -> Self {
        Self { flags }
    }
}

impl<F: FeatureFlags> WorkspaceMapPolicy for FlaggedWorkspaceMap<F> {
    fn maps<'a>(
        &'a self,
        owner: &'a MacroUserIdStr<'_>,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            self.flags
                .load(owner)
                .await
                .inspect_err(|error| {
                    tracing::warn!(?error, "feature flags unavailable; no workspace map");
                })
                .unwrap_or_default()
                .is_enabled(WORKSPACE_MAP)
        })
    }
}
