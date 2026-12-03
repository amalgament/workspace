//! Plan-based model access for the in-memory runtime only.

use agent_api_keys::domain::ModelProvider;
use async_trait::async_trait;
use chat::domain::models::FREE_MODEL;
use model_owner::Owner;
use roles_and_permissions::domain::{model::PermissionId, port::UserRolesAndPermissionsService};

/// The model entitlement resolved from the trusted session owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelAccess {
    /// Only the free model is available.
    Free,
    /// Every model supported by the in-memory engine is available.
    Paid,
}

impl ModelAccess {
    /// Whether the plan permits a model; runtime support is checked separately.
    pub fn allows(self, model: &str) -> bool {
        self == Self::Paid || model == FREE_MODEL
    }

    /// Replace an inaccessible persisted/default model when opening a session.
    pub fn default_model(self, configured: &str) -> &str {
        if self.allows(configured) {
            configured
        } else {
            FREE_MODEL
        }
    }

    /// The supported models this owner may select.
    pub fn models<'a>(self, supported: &[&'a str]) -> Vec<&'a str> {
        supported
            .iter()
            .copied()
            .filter(|model| self.allows(model))
            .collect()
    }
}

/// The models a session may run: its owner's plan access, unless the
/// session's agent runs on its own key, in which case it is that key's
/// provider's models. The plan limits only what Macro pays for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionModels {
    access: ModelAccess,
    agent_key: Option<ModelProvider>,
}

impl SessionModels {
    /// Models from `access`, or from the `agent_key` provider when the
    /// session's agent has a usable key.
    #[must_use]
    pub fn new(access: ModelAccess, agent_key: Option<ModelProvider>) -> Self {
        Self { access, agent_key }
    }

    /// The provider of the agent's key the session's turns run on, if any.
    #[must_use]
    pub fn agent_key(self) -> Option<ModelProvider> {
        self.agent_key
    }

    /// Whether the session may run `model`; runtime support is checked
    /// separately.
    #[must_use]
    pub fn allows(self, model: &str) -> bool {
        match self.agent_key {
            Some(provider) => ModelProvider::of_model(model) == Some(provider),
            None => self.access.allows(model),
        }
    }

    /// Keep a persisted/default model the session may run. Without a key, an
    /// inaccessible one becomes the free model, and so does one the engine no
    /// longer runs (a gateway model taken off the allowlist), so a saved
    /// choice never fails the turn; with one, a model the key cannot run or
    /// the engine no longer runs becomes the first `supported` model the key
    /// can run. When the key can run none, `configured` is kept for opening
    /// the session; a turn asks [`Self::turn_model`], which refuses it.
    #[must_use]
    pub fn default_model<'a>(self, configured: &'a str, supported: &[&'a str]) -> &'a str {
        self.turn_model(configured, supported).unwrap_or(configured)
    }

    /// The model a turn runs on for a saved `configured` model: always one
    /// the engine supports and the session may run. Without a key, the
    /// fallbacks of [`Self::default_model`]; with one, `configured` when the
    /// key runs it and the engine still does, else the first `supported`
    /// model the key runs, else `None`: no model this agent can run.
    #[must_use]
    pub fn turn_model<'a>(self, configured: &'a str, supported: &[&'a str]) -> Option<&'a str> {
        match self.agent_key {
            Some(_) if self.allows(configured) && supported.contains(&configured) => {
                Some(configured)
            }
            Some(_) => supported.iter().copied().find(|model| self.allows(model)),
            None if !supported.contains(&configured) => Some(FREE_MODEL),
            None => Some(self.access.default_model(configured)),
        }
    }

    /// The supported models the session may select.
    #[must_use]
    pub fn models<'a>(self, supported: &[&'a str]) -> Vec<&'a str> {
        supported
            .iter()
            .copied()
            .filter(|model| self.allows(model))
            .collect()
    }
}

/// Failure to resolve or enforce model access. Lookup failures fail closed.
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum ModelAccessError {
    /// Permissions could not be resolved for a user owner.
    #[error("unable to load model permissions")]
    Unavailable,
    /// The requested model requires a paid plan.
    #[error("this model requires a paid plan")]
    Forbidden,
}

/// Resolves current access at discovery, handshake, model changes, and execution.
#[async_trait]
pub trait InMemModelAccess: Send + Sync + 'static {
    /// Resolve access for a trusted owner, never a client-provided plan.
    async fn access(&self, owner: &Owner) -> Result<ModelAccess, ModelAccessError>;
}

/// In-memory model policy backed by the owning permissions domain service.
pub struct PermissionModelAccess<P> {
    permissions: P,
    prepaid: bool,
}

impl<P> PermissionModelAccess<P> {
    /// Construct the policy with the permissions domain service. `prepaid` is
    /// whether every AI call on this deployment is paid from prepaid credit
    /// (`ai_usage::config::requires_prepaid_financial_scope`), read once at
    /// startup.
    pub fn new(permissions: P, prepaid: bool) -> Self {
        Self {
            permissions,
            prepaid,
        }
    }
}

#[async_trait]
impl<P: UserRolesAndPermissionsService> InMemModelAccess for PermissionModelAccess<P> {
    async fn access(&self, owner: &Owner) -> Result<ModelAccess, ModelAccessError> {
        let user = owner.as_user().ok_or(ModelAccessError::Unavailable)?;
        // Where every AI call is paid from prepaid credit, credit is the only
        // limit; the funding check refuses a model without a published rate.
        if self.prepaid {
            return Ok(ModelAccess::Paid);
        }
        let permissions = self
            .permissions
            .get_user_permissions(user)
            .await
            .map_err(|error| {
                tracing::error!(?error, "unable to load in-memory model permissions");
                ModelAccessError::Unavailable
            })?;
        Ok(
            if permissions.contains(&PermissionId::ReadProfessionalFeatures) {
                ModelAccess::Paid
            } else {
                ModelAccess::Free
            },
        )
    }
}

#[cfg(test)]
mod test;
