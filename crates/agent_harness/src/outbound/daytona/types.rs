use std::collections::HashMap;

use serde::Serialize;

/// Name of a prebuilt Daytona snapshot.
#[derive(Debug, Clone, Serialize)]
#[serde(transparent)]
pub struct Snapshot(String);

impl Snapshot {
    /// Wrap a Daytona snapshot name.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }
}

/// Environment variables injected into a sandbox.
#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct Env(HashMap<String, String>);

impl From<HashMap<String, String>> for Env {
    fn from(value: HashMap<String, String>) -> Self {
        Self(value)
    }
}

/// Labels attached to a sandbox.
#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct Labels(HashMap<String, String>);

impl From<HashMap<String, String>> for Labels {
    fn from(value: HashMap<String, String>) -> Self {
        Self(value)
    }
}

/// A sandbox port's externally reachable address.
pub struct PortPreview {
    /// URL the port is reachable at, with no trailing slash.
    pub url: String,
    /// Token expected by the preview proxy, when it requires one.
    pub token: Option<String>,
}

/// API key used to authenticate with Daytona.
#[derive(Clone)]
pub struct DaytonaApiKey(String);

impl DaytonaApiKey {
    /// Wrap a Daytona API credential.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

/// API key sandboxes use to run Anthropic models.
///
/// opencode activates its `anthropic` provider on this variable's value —
/// empty behaves like absent — so it wraps a possibly empty string and is
/// always injected. Empty means the sandbox has no model provider at all
/// (`container/opencode.json` enables only `anthropic`), so managed sessions
/// advertise no models and cannot prompt.
#[derive(Clone)]
pub struct AnthropicApiKey(ModelAccess);

/// How a sandbox reaches Anthropic-shaped models.
#[derive(Clone)]
enum ModelAccess {
    /// Directly, on this key (possibly empty: no model provider).
    Direct(String),
    /// Through the egress's metered model route (`/model/v1/messages`), on
    /// the session's own egress token: every call is charged to the session
    /// owner, and no vendor key enters the sandbox.
    MeteredEgress,
}

/// Anthropic's own API base, for direct access.
pub const ANTHROPIC_DIRECT_BASE_URL: &str = "https://api.anthropic.com/v1";

/// The egress route the metered model access points opencode at. The
/// Anthropic client appends `/messages`.
pub const METERED_MODEL_BASE_PATH: &str = "/model/v1";

impl AnthropicApiKey {
    /// Wrap an Anthropic API credential.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(ModelAccess::Direct(value))
    }

    /// No key: the sandbox's Anthropic client is pointed at the egress's
    /// metered model route (`ANTHROPIC_BASE_URL`) and authenticates with the
    /// session egress token (`ANTHROPIC_API_KEY`, sent as `x-api-key`).
    #[must_use]
    pub fn metered_egress() -> Self {
        Self(ModelAccess::MeteredEgress)
    }

    /// The model provider variables for a sandbox that must never hold a
    /// vendor key (agent37): the metered egress variables when access is
    /// metered, and nothing otherwise, so a direct key never enters it.
    pub(crate) fn metered_sandbox_environment(
        &self,
        egress: &crate::domain::model::SandboxEgress,
    ) -> Vec<(String, String)> {
        match &self.0 {
            ModelAccess::Direct(_) => Vec::new(),
            ModelAccess::MeteredEgress => self.sandbox_environment(egress),
        }
    }

    /// The model provider variables a sandbox with `egress` starts with.
    pub(crate) fn sandbox_environment(
        &self,
        egress: &crate::domain::model::SandboxEgress,
    ) -> Vec<(String, String)> {
        match &self.0 {
            // `container/opencode.json` reads `ANTHROPIC_BASE_URL` into the
            // provider's `baseURL`, so it is always set.
            ModelAccess::Direct(key) => vec![
                (
                    "ANTHROPIC_BASE_URL".to_owned(),
                    ANTHROPIC_DIRECT_BASE_URL.to_owned(),
                ),
                ("ANTHROPIC_API_KEY".to_owned(), key.clone()),
            ],
            ModelAccess::MeteredEgress => vec![
                (
                    "ANTHROPIC_BASE_URL".to_owned(),
                    format!(
                        "{}{METERED_MODEL_BASE_PATH}",
                        egress.base_url.trim_end_matches('/')
                    ),
                ),
                ("ANTHROPIC_API_KEY".to_owned(), egress.session_token.clone()),
            ],
        }
    }
}

/// Settings required to create Daytona-backed containers.
pub struct DaytonaSettings {
    /// Base URL of the Daytona REST API.
    pub api_url: String,
    /// API key used to authenticate with Daytona.
    pub api_key: DaytonaApiKey,
    /// Prebuilt snapshot used to create sandboxes.
    pub snapshot: Snapshot,
    /// Key sandboxes run Anthropic models with.
    pub anthropic_api_key: AnthropicApiKey,
}
